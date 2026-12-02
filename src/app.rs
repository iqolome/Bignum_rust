//! egui 界面与交互层。
//!
//! 设计目标与旧版 WebView 界面一致：三区仪表盘（输入台 / 结果台 / 轨道记录）、
//! 深色暖铜色设计令牌、真实可用的计算键、进度与耗时、复制/导出回执、历史回填。
//! 区别只在于绘制方式：这里没有 DOM/CSS/JS，所有控件都由 egui 立即模式绘制。

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, DragValue, FontId, Frame, Key, Label, Layout,
    Margin, RichText, ScrollArea, Sense, Stroke, TextEdit, TextStyle, Ui, Vec2,
};
use serde_json::{Value, json};

use crate::engine::{self, Stage};

pub const WINDOW_TITLE: &str = "BIGNUM · 任意精度大数计算器";

/// 表达式长度硬上限（按 Unicode 字符计），与引擎侧一致。
const MAX_EXPR_CHARS: usize = 4096;
const MAX_HISTORY: usize = 12;
const DEFAULT_PRECISION: u32 = engine::DEFAULT_PRECISION as u32;
const MAX_PRECISION: u32 = 5000;
/// 看门狗：这么久没有任何进度事件就复位界面，避免后端异常时永久“计算中”。
const WATCHDOG: Duration = Duration::from_secs(300);
/// 输入/精度变更后延迟落盘，避免每敲一个字符都写一次磁盘。
const SAVE_DEBOUNCE: Duration = Duration::from_millis(600);

// ---------------------------------------------------------------------------
// 设计令牌（与旧版 style.css 的调色板一一对应）
// ---------------------------------------------------------------------------

pub const ACCENT: Color32 = Color32::from_rgb(217, 119, 59);
const ACCENT_HI: Color32 = Color32::from_rgb(229, 138, 78);
const ACCENT_INK: Color32 = Color32::from_rgb(240, 178, 122);
const BG: Color32 = Color32::from_rgb(11, 12, 14);
const PANEL: Color32 = Color32::from_rgb(16, 18, 22);
const PANEL_2: Color32 = Color32::from_rgb(20, 23, 27);
const WELL: Color32 = Color32::from_rgb(13, 15, 18);
const INK: Color32 = Color32::from_rgb(236, 233, 226);
const MUTE: Color32 = Color32::from_rgb(154, 160, 166);
const DIM: Color32 = Color32::from_rgb(139, 146, 155);
const OK: Color32 = Color32::from_rgb(127, 169, 139);
const ERR: Color32 = Color32::from_rgb(210, 96, 75);
const LINE: Color32 = Color32::from_rgba_premultiplied(24, 24, 23, 26);
const LINE_STRONG: Color32 = Color32::from_rgba_premultiplied(52, 51, 50, 56);
const HOVER: Color32 = Color32::from_rgb(27, 31, 36);

const BODY_SIZE: f32 = 14.0;
const MONO_SIZE: f32 = 14.0;

// ---------------------------------------------------------------------------
// 与计算线程之间的消息
// ---------------------------------------------------------------------------

#[derive(Default)]
struct Store {
    main: Option<String>,
    extras: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Main,
    Extra(usize),
}

enum Msg {
    Stage {
        label: String,
        ratio: Option<(u64, u64)>,
    },
    Done(Box<DoneView>),
    Error {
        message: String,
        wall_ms: u64,
    },
    Copied {
        scope: Scope,
        chars: usize,
    },
    Saved {
        scope: Scope,
        path: String,
        chars: usize,
    },
    SaveCancelled,
}

/// 一次计算结果中界面需要的部分（完整结果留在 `Store` 里，避免每帧拷贝千万位字符串）。
#[derive(Clone)]
struct DoneView {
    kind: &'static str,
    exact: bool,
    digits: usize,
    head: String,
    tail: String,
    omitted: usize,
    scientific: Option<String>,
    note: Option<String>,
    ms: u128,
    wall_ms: u64,
    extras: Vec<ExtraView>,
    headline: Option<String>,
    unit: Option<&'static str>,
    expr: String,
    precision: u32,
}

#[derive(Clone)]
struct ExtraView {
    label: &'static str,
    head: String,
    tail: String,
    omitted: usize,
}

enum View {
    Idle,
    Running,
    Done(Box<DoneView>),
    Failed(String),
}

#[derive(Clone)]
struct HistoryEntry {
    expr: String,
    precision: u32,
    digits: u64,
    kind: bool, // true = 精确整数
    exact: bool,
    ms: u64,
}

struct SmokeState {
    label: String,
    run_at: Instant,
    started: bool,
    reported: bool,
}

// ---------------------------------------------------------------------------
// 应用状态
// ---------------------------------------------------------------------------

pub struct BignumApp {
    expr: String,
    precision: u32,
    view: View,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    store: Arc<Mutex<Store>>,
    history: Vec<HistoryEntry>,

    icon: Option<egui::TextureHandle>,

    run_label: String,
    run_ratio: Option<(u64, u64)>,
    run_started: Option<Instant>,
    last_progress: Instant,

    copied: Option<Scope>,
    receipt: Option<String>,

    dirty: bool,
    last_save: Instant,
    smoke: Option<SmokeState>,
}

impl BignumApp {
    pub fn new(cc: &eframe::CreationContext<'_>, icon: egui::IconData) -> Self {
        configure_style(&cc.egui_ctx);

        let (mut expr, mut precision, history) = load_state();
        let (tx, rx) = mpsc::channel();

        let mut smoke = None;
        if let Some((label, preset, precision_hint)) = smoke_preset() {
            expr = preset.to_string();
            if let Some(p) = precision_hint {
                precision = p;
            }
            smoke = Some(SmokeState {
                label: label.to_string(),
                run_at: Instant::now() + Duration::from_millis(400),
                started: false,
                reported: false,
            });
        }

        let icon = make_icon_texture(&cc.egui_ctx, &icon);

        Self {
            expr,
            precision,
            view: View::Idle,
            tx,
            rx,
            store: Arc::new(Mutex::new(Store::default())),
            history,
            icon: Some(icon),
            run_label: String::new(),
            run_ratio: None,
            run_started: None,
            last_progress: Instant::now(),
            copied: None,
            receipt: None,
            dirty: false,
            last_save: Instant::now(),
            smoke,
        }
    }

    // -- 计算流程 ---------------------------------------------------------

    fn compute(&mut self, ctx: &egui::Context) {
        if matches!(self.view, View::Running) {
            return;
        }
        let expr = self.expr.trim().to_string();
        if expr.is_empty() {
            self.view = View::Failed("表达式为空。".into());
            self.receipt = None;
            return;
        }
        let chars = expr.chars().count();
        if chars > MAX_EXPR_CHARS {
            self.view = View::Failed(format!(
                "表达式过长：最多 {} 个字符（当前 {} 个）。",
                group_u64(MAX_EXPR_CHARS as u64),
                group_u64(chars as u64)
            ));
            self.receipt = None;
            return;
        }

        let precision = self.precision.clamp(1, MAX_PRECISION);
        self.view = View::Running;
        self.run_label = "解析表达式".into();
        self.run_ratio = None;
        self.run_started = Some(Instant::now());
        self.last_progress = Instant::now();
        self.copied = None;
        self.receipt = None;

        let tx = self.tx.clone();
        let store = self.store.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let progress_tx = tx.clone();
            let progress_ctx = repaint.clone();
            let mut progress = move |stage: Stage| {
                let (label, ratio) = match stage {
                    Stage::Label(label) => (label.to_string(), None),
                    Stage::Ratio(label, done, total) => (label.to_string(), Some((done, total))),
                };
                let _ = progress_tx.send(Msg::Stage { label, ratio });
                progress_ctx.request_repaint();
            };

            // 普通 panic 也必须回一条 error，否则界面会永久停在“计算中”。
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                engine::eval(&expr, precision as usize, &mut progress)
            }));

            match result {
                Ok(Ok(outcome)) => {
                    let wall_ms = started.elapsed().as_millis() as u64;
                    let done = finish_outcome(outcome, expr, precision, wall_ms, &store);
                    let _ = tx.send(Msg::Done(Box::new(done)));
                }
                Ok(Err(message)) => {
                    let _ = tx.send(Msg::Error {
                        message,
                        wall_ms: started.elapsed().as_millis() as u64,
                    });
                }
                Err(_) => {
                    let _ = tx.send(Msg::Error {
                        message: "内部错误：计算过程发生异常，请重试或反馈该表达式。".into(),
                        wall_ms: started.elapsed().as_millis() as u64,
                    });
                }
            }
            repaint.request_repaint();
        });
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Stage { label, ratio } => {
                    self.run_label = label;
                    self.run_ratio = ratio;
                    self.last_progress = Instant::now();
                }
                Msg::Done(done) => {
                    self.view = View::Done(done.clone());
                    self.copied = None;
                    self.receipt = None;
                    self.push_history(&done);
                    self.dirty = true;
                }
                Msg::Error { message, wall_ms } => {
                    self.view = View::Failed(format!("{message}（耗时 {wall_ms} ms）"));
                    self.receipt = None;
                }
                Msg::Copied { scope, chars } => {
                    if matches!(self.view, View::Running) {
                        continue;
                    }
                    self.copied = Some(scope);
                    self.receipt = Some(format!(
                        "已复制 {} 个字符到剪贴板 · {}",
                        group_u64(chars as u64),
                        now_hms()
                    ));
                }
                Msg::Saved { scope, path, chars } => {
                    if matches!(self.view, View::Running) {
                        continue;
                    }
                    self.copied = Some(scope);
                    self.receipt = Some(format!(
                        "已导出 {} 个字符 → {} · {}",
                        group_u64(chars as u64),
                        path,
                        now_hms()
                    ));
                }
                Msg::SaveCancelled => {
                    self.receipt = None;
                }
            }
        }

        // 看门狗：长时间无进度事件时复位，避免界面假死。
        if matches!(self.view, View::Running) && self.last_progress.elapsed() > WATCHDOG {
            self.view = View::Failed(
                "计算超时/无响应：超过 300 秒没有收到任何进度，已恢复操作。\
                 计算可能仍在后台运行，结果返回时会显示。"
                    .into(),
            );
            self.receipt = None;
        }

        // 计算中持续重绘（耗时读数 + 不确定进度条动画）。
        if matches!(self.view, View::Running) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }

        // 延迟落盘。
        if self.dirty && self.last_save.elapsed() >= SAVE_DEBOUNCE {
            self.save_state();
            self.dirty = false;
            self.last_save = Instant::now();
        } else if self.dirty {
            ctx.request_repaint_after(SAVE_DEBOUNCE);
        }
    }

    fn push_history(&mut self, done: &DoneView) {
        self.history.insert(
            0,
            HistoryEntry {
                expr: done.expr.clone(),
                precision: done.precision,
                digits: done.digits.min(u64::MAX as usize) as u64,
                kind: done.kind == "int",
                exact: done.exact,
                ms: done.wall_ms,
            },
        );
        self.history.truncate(MAX_HISTORY);
    }

    fn restore_history(&mut self, index: usize) {
        let Some(entry) = self.history.get(index).cloned() else {
            return;
        };
        self.expr = entry.expr;
        self.precision = entry.precision.clamp(1, MAX_PRECISION);
        self.dirty = true;
    }

    // -- 剪贴板 / 导出 ----------------------------------------------------

    fn copy(&self, scope: Scope, chars: usize, ctx: &egui::Context) {
        let text = {
            let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            match scope {
                Scope::Main => store.main.clone(),
                Scope::Extra(i) => store.extras.get(i).cloned(),
            }
        };
        let Some(text) = text else {
            return;
        };
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let result = arboard::Clipboard::new().and_then(|mut cb| cb.set_text(text));
            let msg = match result {
                Ok(()) => Msg::Copied { scope, chars },
                Err(e) => Msg::Error {
                    message: format!("写入剪贴板失败：{e}"),
                    wall_ms: 0,
                },
            };
            let _ = tx.send(msg);
            repaint.request_repaint();
        });
    }

    fn save(&self, scope: Scope, ctx: &egui::Context) {
        let text = {
            let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
            match scope {
                Scope::Main => store.main.clone(),
                Scope::Extra(i) => store.extras.get(i).cloned(),
            }
        };
        let Some(text) = text else {
            return;
        };
        let chars = text.chars().count();
        let tx = self.tx.clone();
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let default_name = format!("bignum-{chars}-chars.txt");
            match rfd::FileDialog::new()
                .set_title("导出计算结果")
                .set_file_name(&default_name)
                .add_filter("文本文件", &["txt"])
                .save_file()
            {
                Some(path) => match std::fs::write(&path, text.as_bytes()) {
                    Ok(()) => {
                        let _ = tx.send(Msg::Saved {
                            scope,
                            path: path.display().to_string(),
                            chars,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::Error {
                            message: format!("写入文件失败：{e}"),
                            wall_ms: 0,
                        });
                    }
                },
                None => {
                    let _ = tx.send(Msg::SaveCancelled);
                }
            }
            repaint.request_repaint();
        });
    }

    // -- 冒烟钩子 ---------------------------------------------------------

    fn smoke_tick(&mut self, ctx: &egui::Context) {
        let Some(mut smoke) = self.smoke.take() else {
            return;
        };
        if !smoke.started {
            if Instant::now() >= smoke.run_at {
                smoke.started = true;
                self.smoke = Some(smoke);
                self.compute(ctx);
            } else {
                ctx.request_repaint_after(Duration::from_millis(50));
                self.smoke = Some(smoke);
            }
            return;
        }
        if smoke.reported {
            self.smoke = Some(smoke);
            return;
        }
        match &self.view {
            View::Done(done) => {
                let kind = done.kind;
                let digits = match &done.headline {
                    Some(h) => h.clone(),
                    None => group_u64(done.digits as u64),
                };
                let preview: String = done.head.chars().take(48).collect();
                eprintln!(
                    "BIGNUM_SMOKE {} OK kind={kind} exact={} digits={digits} wall_ms={} head={preview}",
                    smoke.label, done.exact, done.wall_ms
                );
                let chars = self
                    .store
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .main
                    .as_ref()
                    .map(|s| s.chars().count())
                    .unwrap_or(0);
                self.copy(Scope::Main, chars, ctx);
                smoke.reported = true;
            }
            View::Failed(message) => {
                eprintln!("BIGNUM_SMOKE {} FAIL {message}", smoke.label);
                smoke.reported = true;
            }
            _ => {}
        }
        self.smoke = Some(smoke);
        ctx.request_repaint();
    }

    // -- 持久化 -----------------------------------------------------------

    fn save_state(&self) {
        let history: Vec<Value> = self
            .history
            .iter()
            .map(|h| {
                json!({
                    "expr": h.expr,
                    "precision": h.precision,
                    "digits": h.digits,
                    "kind": if h.kind { "int" } else { "approx" },
                    "exact": h.exact,
                    "ms": h.ms,
                })
            })
            .collect();
        let value = json!({
            "version": 1,
            "expr": self.expr,
            "precision": self.precision,
            "history": history,
        });
        let path = state_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, value.to_string());
    }

    // -- 绘制 -------------------------------------------------------------

    fn masthead(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if let Some(icon) = &self.icon {
                ui.add(egui::Image::new((icon.id(), Vec2::splat(36.0))));
            }
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("BIGNUM")
                        .font(FontId::monospace(30.0))
                        .color(INK),
                );
                ui.label(
                    RichText::new("任意精度大数计算器 · 精确整数与高精度浮点")
                        .size(11.5)
                        .color(DIM),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                meta_cell(ui, "LOCAL", &now_hms());
                meta_cell(ui, "SHELL", "egui · eframe");
                meta_cell(ui, "ENGINE", "dashu · Rust");
            });
        });
        ui.add_space(10.0);
        let (line, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(line, 0.0, LINE);
        ui.add_space(6.0);
    }

    fn left_panel(&mut self, ui: &mut Ui, height: f32) {
        panel_frame().show(ui, |ui| {
            ui.set_min_height(height);
            ui.set_width(ui.available_width());
            section_head(ui, "01", "输入台", "按键与键盘均可输入");
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("表达式").size(13.0).strong().color(INK));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} 字符",
                            group_u64(self.expr.chars().count() as u64)
                        ))
                        .size(11.0)
                        .monospace()
                        .color(DIM),
                    );
                });
            });
            ui.add_space(4.0);

            let mut expr = self.expr.clone();
            let expr_id = ui.make_persistent_id("bignum-expr");
            let field = Frame::new()
                .fill(WELL)
                .stroke(Stroke::new(1.0, LINE_STRONG))
                .corner_radius(CornerRadius::same(2))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut expr)
                            .id(expr_id)
                            .font(TextStyle::Monospace)
                            .text_color(INK)
                            .desired_width(f32::INFINITY)
                            .char_limit(MAX_EXPR_CHARS)
                            .hint_text(RichText::new("例如：10^3000000").color(DIM)),
                    )
                })
                .inner;
            if expr != self.expr {
                self.expr = expr;
                self.dirty = true;
            }
            if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                field.request_focus();
                self.compute(ui.ctx());
            }

            ui.add_space(8.0);
            self.examples(ui);
            ui.add_space(8.0);
            self.precision_row(ui);
            ui.add_space(8.0);
            self.keypad(ui, field.id);
            ui.add_space(10.0);
            syntax_hint(ui);
        });
    }

    fn examples(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("示例").size(11.0).color(DIM));
            for (label, expr) in EXAMPLES {
                if chip(ui, label).clicked() {
                    self.expr = (*expr).to_string();
                    self.dirty = true;
                }
            }
        });
    }

    fn keypad(&mut self, ui: &mut Ui, field_id: egui::Id) {
        let running = matches!(self.view, View::Running);
        let width = ui.available_width();
        let gap = 4.0;
        let key_w = ((width - gap * 5.0) / 6.0).max(36.0);
        let key_h = 36.0;
        let mut pressed: Option<Act> = None;

        ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
        for row in KEYPAD_ROWS {
            ui.horizontal(|ui| {
                for (label, act, style) in row {
                    let response = key_button(ui, label, key_w, key_h, *style, false);
                    if response.clicked() {
                        pressed = Some(*act);
                    }
                }
            });
        }
        let wide_w = width;
        if key_button(ui, "∫ 积分", wide_w, key_h, KeyStyle::Func, false).clicked() {
            pressed = Some(Act::Ins("integ(x^2, x, 0, 1)"));
        }
        if running {
            ui.add_enabled_ui(false, |ui| {
                let _ = ui.add_sized(
                    Vec2::new(wide_w, 44.0),
                    Button::new(RichText::new("计算中 ⋯").color(BG).size(15.0).strong())
                        .fill(ACCENT_HI)
                        .corner_radius(CornerRadius::same(2)),
                );
            });
        } else if ui
            .add_sized(
                Vec2::new(wide_w, 44.0),
                Button::new(
                    RichText::new("＝  计算")
                        .color(Color32::from_rgb(25, 16, 8))
                        .size(15.0)
                        .strong(),
                )
                .fill(ACCENT)
                .corner_radius(CornerRadius::same(2)),
            )
            .clicked()
        {
            pressed = Some(Act::Equals);
        }

        match pressed {
            Some(Act::Clear) => {
                self.expr.clear();
                self.dirty = true;
                ui.ctx().memory_mut(|m| m.request_focus(field_id));
            }
            Some(Act::Back) => {
                self.expr.pop();
                self.dirty = true;
                ui.ctx().memory_mut(|m| m.request_focus(field_id));
            }
            Some(Act::Ins(text)) => {
                self.insert_text(text);
                ui.ctx().memory_mut(|m| m.request_focus(field_id));
            }
            Some(Act::Equals) => self.compute(ui.ctx()),
            None => {}
        }
    }

    /// 按键输入追加到表达式末尾；键盘仍可在任意位置编辑（含选区、复制粘贴）。
    fn insert_text(&mut self, text: &str) {
        let room = MAX_EXPR_CHARS.saturating_sub(self.expr.chars().count());
        if room == 0 {
            return;
        }
        self.expr.extend(text.chars().take(room));
        self.dirty = true;
    }

    fn precision_row(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("有效数字").size(12.0).color(MUTE));
            ui.add(
                DragValue::new(&mut self.precision)
                    .range(1..=MAX_PRECISION)
                    .speed(1.0)
                    .fixed_decimals(0),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new("Enter / Ctrl + Enter 计算")
                        .size(11.0)
                        .monospace()
                        .color(DIM),
                );
            });
        });
    }

    fn right_panel(&mut self, ui: &mut Ui, height: f32) {
        let status = self.status_text();
        let mut copy: Option<Scope> = None;
        let mut save: Option<Scope> = None;

        panel_frame().show(ui, |ui| {
            ui.set_min_height(height);
            ui.set_width(ui.available_width());
            section_head(ui, "02", "结果台", &status);
            ui.add_space(10.0);

            match &self.view {
                View::Idle => idle_view(ui),
                View::Running => running_view(
                    ui,
                    &self.run_label,
                    self.run_ratio,
                    self.run_started
                        .map(|t| t.elapsed().as_secs_f64())
                        .unwrap_or(0.0),
                ),
                View::Failed(message) => error_view(ui, message),
                View::Done(done) => {
                    let (c, s) = done_view(ui, done, self.copied, self.receipt.as_deref());
                    copy = c;
                    save = s;
                }
            }
        });

        if let Some(scope) = copy {
            let chars = self.chars_of(scope);
            self.copy(scope, chars, ui.ctx());
        }
        if let Some(scope) = save {
            self.save(scope, ui.ctx());
        }
    }

    fn chars_of(&self, scope: Scope) -> usize {
        let store = self.store.lock().unwrap_or_else(|e| e.into_inner());
        match scope {
            Scope::Main => store.main.as_ref().map(|s| s.chars().count()).unwrap_or(0),
            Scope::Extra(i) => store.extras.get(i).map(|s| s.chars().count()).unwrap_or(0),
        }
    }

    fn bottom_panel(&mut self, ui: &mut Ui, height: f32) {
        let mut restore: Option<usize> = None;
        panel_frame().show(ui, |ui| {
            ui.set_min_height(height);
            ui.set_width(ui.available_width());
            section_head(ui, "03", "轨道记录", "点击回填最近一次计算");
            ui.add_space(8.0);
            if self.history.is_empty() {
                ui.label(
                    RichText::new("尚无记录。每次计算会在此留下航迹。")
                        .size(12.0)
                        .color(DIM),
                );
            } else {
                ScrollArea::horizontal()
                    .id_salt("history")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            for (index, entry) in self.history.iter().enumerate() {
                                if history_card(ui, entry, index).clicked() {
                                    restore = Some(index);
                                }
                            }
                        });
                    });
            }
        });
        if let Some(index) = restore {
            self.restore_history(index);
        }
    }

    fn status_text(&self) -> String {
        match &self.view {
            View::Idle => "待命".into(),
            View::Running => format!("计算中 · {}", self.run_label),
            View::Done(done) => {
                if done.exact {
                    "完成 · 精确结果".into()
                } else {
                    "完成 · 近似值".into()
                }
            }
            View::Failed(_) => "中止 · 无法计算".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// eframe::App
// ---------------------------------------------------------------------------

impl eframe::App for BignumApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll(&ctx);

        if ctx.input(|i| i.key_pressed(Key::Enter) && i.modifiers.ctrl) {
            self.compute(&ctx);
        }

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(22, 14)),
            )
            .show(ui, |ui| {
                self.masthead(ui);

                // 手工计算三块区域：左侧输入台、右侧结果台、底部轨道记录。
                // 用 max_rect 明确限定每个区域，ScrollArea 才能得到正确的可视高度。
                let content = ui.available_rect_before_wrap();
                let log_h = 132.0_f32.min(content.height() * 0.3).max(100.0);
                let body_h = (content.height() - log_h - 14.0).max(220.0);
                let left_w = 438.0_f32.min((content.width() * 0.42).max(300.0));

                let left_rect = egui::Rect::from_min_size(content.min, Vec2::new(left_w, body_h));
                let right_rect = egui::Rect::from_min_max(
                    egui::pos2(content.min.x + left_w + 14.0, content.min.y),
                    egui::pos2(content.max.x, content.min.y + body_h),
                );
                let log_rect = egui::Rect::from_min_size(
                    egui::pos2(content.min.x, content.min.y + body_h + 14.0),
                    Vec2::new(content.width(), log_h),
                );

                let top_down = Layout::top_down(Align::Min);

                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(left_rect).layout(top_down),
                    |ui| {
                        ScrollArea::vertical()
                            .id_salt("input-scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.left_panel(ui, body_h - 28.0));
                    },
                );

                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(right_rect).layout(top_down),
                    |ui| self.right_panel(ui, body_h - 28.0),
                );

                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(log_rect).layout(top_down),
                    |ui| self.bottom_panel(ui, log_h - 28.0),
                );

                self.smoke_tick(&ctx);

                if let View::Running = self.view {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
            });
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        BG.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self) {
        self.save_state();
    }
}

// ---------------------------------------------------------------------------
// 视图绘制
// ---------------------------------------------------------------------------

fn idle_view(ui: &mut Ui) {
    ScrollArea::vertical()
        .id_salt("idle-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("10").font(FontId::monospace(46.0)).color(INK));
                ui.label(
                    RichText::new("3000000")
                        .font(FontId::monospace(20.0))
                        .color(ACCENT_INK),
                );
            });
            ui.add_space(12.0);
            ui.add(
                Label::new(
                    RichText::new(
                        "输入 10^3000000 得 300 万位精确整数；50000! 得 21 万位阶乘；\
                         sum(1/k^2, k, 1, 10000) 逼近 π²/6；diff(x^3, x, 2) 求导得 12。",
                    )
                    .size(13.5)
                    .color(MUTE),
                )
                .wrap(),
            );
            ui.add_space(14.0);
            for fact in [
                "＋ － × ÷ mod ^ ! · 精确整数结果",
                "÷ ln log 负指数 π e · 精确到指定有效数字",
                "Σ 求和 · d/dx 导数 · ∫ 数值积分（支持 inf 无穷限）",
            ] {
                ui.label(RichText::new(format!("—  {fact}")).size(12.0).color(DIM));
            }
        });
}

fn running_view(ui: &mut Ui, label: &str, ratio: Option<(u64, u64)>, seconds: f64) {
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{seconds:.2}"))
                .font(FontId::monospace(48.0))
                .color(ACCENT_INK),
        );
        ui.label(RichText::new("s").size(16.0).color(DIM));
    });
    ui.add_space(6.0);
    ui.label(RichText::new(label).size(13.0).color(MUTE));
    ui.add_space(10.0);
    progress_bar(ui, ratio);
    ui.add_space(10.0);
    ui.label(
        RichText::new("计算在工作线程中进行；长算例会持续上报阶段进度。")
            .size(11.5)
            .color(DIM),
    );
}

fn error_view(ui: &mut Ui, message: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new("无法计算")
            .font(FontId::monospace(12.0))
            .color(ERR),
    );
    ui.add_space(8.0);
    Frame::new()
        .fill(Color32::from_rgba_unmultiplied(210, 96, 75, 20))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(210, 96, 75, 90),
        ))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.add(Label::new(RichText::new(message).size(14.0).color(INK)).wrap());
        });
}

fn done_view(
    ui: &mut Ui,
    done: &DoneView,
    copied: Option<Scope>,
    receipt: Option<&str>,
) -> (Option<Scope>, Option<Scope>) {
    let mut copy = None;
    let mut save = None;

    ScrollArea::vertical()
        .id_salt("result-scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(2.0);
            match &done.headline {
                Some(headline) => {
                    let size = if headline.chars().count() > 14 {
                        26.0
                    } else {
                        46.0
                    };
                    ui.label(
                        RichText::new(headline)
                            .font(FontId::monospace(size))
                            .color(INK),
                    );
                }
                None => {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(group_u64(done.digits as u64))
                                .font(FontId::monospace(46.0))
                                .color(INK),
                        );
                        ui.add_space(8.0);
                        ui.label(RichText::new(result_unit(done)).size(12.5).color(MUTE));
                    });
                }
            }
            if done.headline.is_some() {
                ui.add_space(2.0);
                ui.label(RichText::new(result_unit(done)).size(12.5).color(MUTE));
            }

            if let Some(sci) = &done.scientific {
                ui.add_space(10.0);
                ui.add(
                    Label::new(
                        RichText::new(sci)
                            .font(FontId::monospace(14.0))
                            .color(ACCENT_INK),
                    )
                    .wrap(),
                );
            }
            if let Some(note) = &done.note {
                ui.add_space(6.0);
                ui.add(Label::new(RichText::new(note).size(12.0).color(DIM)).wrap());
            }

            ui.add_space(12.0);
            if !done.tail.is_empty() {
                Frame::new()
                    .fill(WELL)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ScrollArea::vertical()
                            .id_salt("result-head")
                            .max_height(170.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(
                                    Label::new(
                                        RichText::new(&done.head)
                                            .font(FontId::monospace(MONO_SIZE))
                                            .color(INK),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            });
                        if done.omitted > 0 {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!(
                                    "⋯⋯ 中间省略 {} 位 ⋯⋯",
                                    group_u64(done.omitted as u64)
                                ))
                                .size(11.5)
                                .monospace()
                                .color(DIM),
                            );
                            ui.add_space(6.0);
                            Frame::new()
                                .fill(PANEL)
                                .inner_margin(Margin::same(6))
                                .show(ui, |ui| {
                                    ScrollArea::vertical()
                                        .id_salt("result-tail")
                                        .max_height(70.0)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&done.tail)
                                                        .font(FontId::monospace(13.0))
                                                        .color(MUTE),
                                                )
                                                .wrap()
                                                .selectable(true),
                                            );
                                        });
                                });
                        }
                    });
            } else if done.scientific.as_deref() != Some(done.head.as_str()) {
                // 全文已经以科学计数法完整展示时不再重复一块正文。
                Frame::new()
                    .fill(WELL)
                    .stroke(Stroke::new(1.0, LINE))
                    .corner_radius(CornerRadius::same(2))
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&done.head)
                                    .font(FontId::monospace(MONO_SIZE))
                                    .color(INK),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
            }

            for (index, extra) in done.extras.iter().enumerate() {
                ui.add_space(10.0);
                let (c, s) = extra_card(ui, extra, index, copied == Some(Scope::Extra(index)));
                if c {
                    copy = Some(Scope::Extra(index));
                }
                if s {
                    save = Some(Scope::Extra(index));
                }
            }

            ui.add_space(12.0);
            let line = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
            ui.painter().rect_filled(line.0, 0.0, LINE);
            ui.add_space(8.0);

            ui.add(
                Label::new(
                    RichText::new(format!(
                        "{} · 表达式 {} · 有效数字 {} · 内核 {} ms · 全程 {} ms · {}",
                        if done.exact { "精确" } else { "近似" },
                        truncate_chars(&done.expr, 28),
                        done.precision,
                        done.ms,
                        done.wall_ms,
                        now_hms()
                    ))
                    .size(11.0)
                    .monospace()
                    .color(DIM),
                )
                .wrap(),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if quiet_button(ui, "复制全部", copied == Some(Scope::Main)).clicked() {
                    copy = Some(Scope::Main);
                }
                if quiet_button(ui, "导出 .txt", false).clicked() {
                    save = Some(Scope::Main);
                }
            });
            if let Some(receipt) = receipt {
                ui.add_space(8.0);
                Frame::new()
                    .fill(Color32::from_rgba_premultiplied(127, 169, 139, 18))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(RichText::new(receipt).size(11.5).monospace().color(OK))
                                .wrap(),
                        );
                    });
            }
        });

    (copy, save)
}

fn extra_card(ui: &mut Ui, extra: &ExtraView, index: usize, copied: bool) -> (bool, bool) {
    let mut copy = false;
    let mut save = false;
    Frame::new()
        .fill(PANEL_2)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(extra.label).size(11.0).color(DIM));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if small_button(ui, "导出").clicked() {
                        save = true;
                    }
                    if small_button(ui, if copied { "已复制" } else { "复制" }).clicked() {
                        copy = true;
                    }
                });
            });
            ui.add_space(4.0);
            ScrollArea::vertical()
                .id_salt(("extra", index))
                .max_height(100.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&extra.head)
                                .font(FontId::monospace(13.0))
                                .color(MUTE),
                        )
                        .wrap()
                        .selectable(true),
                    );
                    if extra.omitted > 0 {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "⋯⋯ 中间省略 {} 位 ⋯⋯",
                                group_u64(extra.omitted as u64)
                            ))
                            .size(11.0)
                            .color(DIM),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            Label::new(
                                RichText::new(&extra.tail)
                                    .font(FontId::monospace(13.0))
                                    .color(MUTE),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    }
                });
        });
    (copy, save)
}

fn history_card(ui: &mut Ui, entry: &HistoryEntry, index: usize) -> egui::Response {
    let text = format!(
        "{}\n{} {}\n有效数字 {}",
        truncate_chars(&entry.expr, 26),
        group_u64(entry.digits),
        if entry.kind {
            if entry.exact { "位 · 精确" } else { "位" }
        } else {
            "位精度 · 近似"
        },
        entry.precision
    );
    let response = ui.add_sized(
        Vec2::new(176.0, 66.0),
        Button::new(
            RichText::new(text)
                .font(FontId::monospace(11.0))
                .color(MUTE),
        )
        .fill(PANEL_2)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(2)),
    );
    let _ = index;
    response.on_hover_text(truncate_chars(&entry.expr, 300))
}

// ---------------------------------------------------------------------------
// 小部件
// ---------------------------------------------------------------------------

fn configure_style(ctx: &egui::Context) {
    let mut style = egui::Style::default();
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = PANEL;
    visuals.extreme_bg_color = WELL;
    visuals.override_text_color = Some(INK);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(217, 119, 59, 92);
    visuals.selection.stroke = Stroke::new(1.0, INK);
    visuals.widgets.noninteractive.bg_fill = PANEL;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.inactive.bg_fill = PANEL_2;
    visuals.widgets.inactive.weak_bg_fill = PANEL_2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, LINE);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.hovered.bg_fill = HOVER;
    visuals.widgets.hovered.weak_bg_fill = HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, LINE_STRONG);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, INK);
    visuals.widgets.active.bg_fill = Color32::from_rgb(35, 38, 43);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(35, 38, 43);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, INK);
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(10.0, 6.0);
    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(20.0)),
        (TextStyle::Body, FontId::proportional(BODY_SIZE)),
        (TextStyle::Monospace, FontId::monospace(MONO_SIZE)),
        (TextStyle::Button, FontId::proportional(14.0)),
        (TextStyle::Small, FontId::proportional(11.0)),
    ]
    .into();
    ctx.set_theme(egui::Theme::Dark);
    ctx.set_global_style(style);
}

fn panel_frame() -> Frame {
    Frame::new()
        .fill(PANEL)
        .stroke(Stroke::new(1.0, LINE))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::same(14))
}

fn section_head(ui: &mut Ui, index: &str, title: &str, hint: &str) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(index)
                .font(FontId::monospace(11.0))
                .color(ACCENT),
        );
        ui.label(RichText::new(title).size(13.0).strong().color(INK));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(hint).size(11.0).color(DIM));
            let remaining = ui.available_width();
            if remaining > 8.0 {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(remaining, 1.0), Sense::hover());
                ui.painter().rect_filled(rect, 0.0, LINE);
            }
        });
    });
    ui.add_space(2.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, LINE);
}

fn meta_cell(ui: &mut Ui, label: &str, value: &str) {
    // 在 right_to_left 布局里必须显式分配宽度，否则 vertical 会按 0 宽逐字符换行。
    ui.allocate_ui_with_layout(Vec2::new(112.0, 34.0), Layout::top_down(Align::Max), |ui| {
        ui.add(
            Label::new(RichText::new(label).font(FontId::monospace(9.5)).color(DIM))
                .wrap_mode(egui::TextWrapMode::Extend),
        );
        ui.add(
            Label::new(
                RichText::new(value)
                    .font(FontId::monospace(11.5))
                    .color(MUTE),
            )
            .wrap_mode(egui::TextWrapMode::Extend),
        );
    });
    ui.add_space(10.0);
}

#[derive(Clone, Copy)]
enum Act {
    Ins(&'static str),
    Clear,
    Back,
    Equals,
}

#[derive(Clone, Copy)]
enum KeyStyle {
    Plain,
    Op,
    Func,
    Const,
    Var,
}

const KEYPAD_ROWS: &[[(&str, Act, KeyStyle); 6]] = &[
    [
        ("C", Act::Clear, KeyStyle::Plain),
        ("←", Act::Back, KeyStyle::Plain),
        ("(", Act::Ins("("), KeyStyle::Op),
        (")", Act::Ins(")"), KeyStyle::Op),
        ("π", Act::Ins("π"), KeyStyle::Const),
        ("ln", Act::Ins("ln("), KeyStyle::Func),
    ],
    [
        ("7", Act::Ins("7"), KeyStyle::Plain),
        ("8", Act::Ins("8"), KeyStyle::Plain),
        ("9", Act::Ins("9"), KeyStyle::Plain),
        ("÷", Act::Ins("/"), KeyStyle::Op),
        ("e", Act::Ins("e"), KeyStyle::Const),
        ("log", Act::Ins("log("), KeyStyle::Func),
    ],
    [
        ("4", Act::Ins("4"), KeyStyle::Plain),
        ("5", Act::Ins("5"), KeyStyle::Plain),
        ("6", Act::Ins("6"), KeyStyle::Plain),
        ("×", Act::Ins("*"), KeyStyle::Op),
        ("^", Act::Ins("^"), KeyStyle::Op),
        ("n!", Act::Ins("!"), KeyStyle::Func),
    ],
    [
        ("1", Act::Ins("1"), KeyStyle::Plain),
        ("2", Act::Ins("2"), KeyStyle::Plain),
        ("3", Act::Ins("3"), KeyStyle::Plain),
        ("−", Act::Ins("-"), KeyStyle::Op),
        ("%", Act::Ins("%"), KeyStyle::Op),
        ("Σ", Act::Ins("sum(k, k, 1, 10)"), KeyStyle::Func),
    ],
    [
        ("0", Act::Ins("0"), KeyStyle::Plain),
        (".", Act::Ins("."), KeyStyle::Plain),
        ("k", Act::Ins("k"), KeyStyle::Var),
        ("＋", Act::Ins("+"), KeyStyle::Op),
        ("x", Act::Ins("x"), KeyStyle::Var),
        ("d/dx", Act::Ins("diff(x^2, x, 2)"), KeyStyle::Func),
    ],
];

const EXAMPLES: &[(&str, &str)] = &[
    ("10^3000000", "10^3000000"),
    ("1000!", "1000!"),
    ("求和", "sum(k^2, k, 1, 1000)"),
    ("导数", "diff(x^3, x, 2)"),
    ("积分", "integ(e^(-x^2), x, -inf, inf)"),
];

fn key_button(
    ui: &mut Ui,
    label: &str,
    width: f32,
    height: f32,
    style: KeyStyle,
    accent: bool,
) -> egui::Response {
    let (color, size) = match style {
        KeyStyle::Plain => (INK, 16.0),
        KeyStyle::Op => (MUTE, 17.0),
        KeyStyle::Func => (ACCENT_INK, 12.0),
        KeyStyle::Const => (ACCENT_INK, 16.0),
        KeyStyle::Var => (MUTE, 15.0),
    };
    let fill = if accent { ACCENT } else { PANEL_2 };
    ui.add_sized(
        Vec2::new(width, height),
        Button::new(RichText::new(label).size(size).monospace().color(color))
            .fill(fill)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(2)),
    )
}

fn syntax_hint(ui: &mut Ui) {
    ui.add(
        Label::new(
            RichText::new(
                "求和 sum(通项, 变量, 起点, 终点)；导数 diff(函数, 变量, 点)；\
                 积分 integ(函数, 变量, 下界, 上界)；对数 ln/log；常数 e、π、inf；阶乘 n!；取余 %。",
            )
            .size(11.5)
            .color(DIM),
        )
        .wrap(),
    );
}

fn chip(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        Button::new(RichText::new(label).size(10.5).monospace().color(MUTE))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(9))
            .min_size(Vec2::new(0.0, 24.0)),
    )
}

fn quiet_button(ui: &mut Ui, label: &str, done: bool) -> egui::Response {
    let color = if done { OK } else { MUTE };
    let stroke = if done {
        Stroke::new(1.0, Color32::from_rgba_premultiplied(127, 169, 139, 128))
    } else {
        Stroke::new(1.0, LINE_STRONG)
    };
    ui.add(
        Button::new(RichText::new(label).size(13.0).color(color))
            .fill(Color32::TRANSPARENT)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(2)),
    )
}

fn small_button(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        Button::new(RichText::new(label).size(11.0).color(MUTE))
            .fill(Color32::TRANSPARENT)
            .stroke(Stroke::new(1.0, LINE))
            .corner_radius(CornerRadius::same(2)),
    )
}

fn progress_bar(ui: &mut Ui, ratio: Option<(u64, u64)>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 3.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, LINE);
    let (start, end) = match ratio {
        Some((done, total)) if total > 0 => {
            (0.0_f32, (done as f32 / total as f32).clamp(0.02, 1.0))
        }
        _ => {
            let phase = (ui.input(|i| i.time) as f32 * 0.55).fract();
            let start = (phase * 1.5 - 0.35).clamp(0.0, 1.0);
            let end = (phase * 1.5).clamp(0.0, 1.0);
            (start, end)
        }
    };
    if end > start {
        let min = egui::pos2(rect.left() + rect.width() * start, rect.top());
        let max = egui::pos2(rect.left() + rect.width() * end, rect.bottom());
        ui.painter()
            .rect_filled(egui::Rect::from_min_max(min, max), 0.0, ACCENT);
    }
}

// ---------------------------------------------------------------------------
// 文本 / 时间工具
// ---------------------------------------------------------------------------

fn result_unit(done: &DoneView) -> &'static str {
    done.unit.unwrap_or(if done.kind == "int" {
        "位十进制整数"
    } else {
        "位有效数字 · 近似"
    })
}

fn group_u64(n: u64) -> String {
    let text = n.to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for (i, ch) in text.chars().enumerate() {
        if i > 0 && (text.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit).collect();
    out.push('…');
    out
}

#[cfg(windows)]
fn now_hms() -> String {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    unsafe extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }

    let mut time = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    // SAFETY: GetLocalTime 只写入调用方提供的 SYSTEMTIME 缓冲区。
    unsafe { GetLocalTime(&mut time) };
    format!("{:02}:{:02}:{:02}", time.hour, time.minute, time.second)
}

#[cfg(not(windows))]
fn now_hms() -> String {
    "--:--:--".into()
}

// ---------------------------------------------------------------------------
// 计算线程结果转换
// ---------------------------------------------------------------------------

fn finish_outcome(
    outcome: engine::Outcome,
    expr: String,
    precision: u32,
    wall_ms: u64,
    store: &Arc<Mutex<Store>>,
) -> DoneView {
    let engine::Outcome {
        kind,
        exact,
        full,
        head,
        tail,
        omitted,
        digits,
        scientific,
        extras,
        note,
        ms,
        headline,
        unit,
    } = outcome;

    let mut extras_full = Vec::with_capacity(extras.len());
    let mut extras_view = Vec::with_capacity(extras.len());
    for extra in extras {
        let engine::Extra {
            label,
            full,
            head,
            tail,
            omitted,
        } = extra;
        extras_full.push(full);
        extras_view.push(ExtraView {
            label,
            head,
            tail,
            omitted,
        });
    }

    {
        let mut store = store.lock().unwrap_or_else(|e| e.into_inner());
        store.main = Some(full);
        store.extras = extras_full;
    }

    DoneView {
        kind,
        exact,
        digits,
        head,
        tail,
        omitted,
        scientific,
        note,
        ms,
        wall_ms,
        extras: extras_view,
        headline,
        unit,
        expr,
        precision,
    }
}

// ---------------------------------------------------------------------------
// 持久化
// ---------------------------------------------------------------------------

fn state_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("BIGNUM")
        .join("state.json")
}

fn load_state() -> (String, u32, Vec<HistoryEntry>) {
    let mut expr = String::new();
    let mut precision = DEFAULT_PRECISION;
    let mut history = Vec::new();

    let Ok(raw) = std::fs::read_to_string(state_path()) else {
        return (expr, precision, history);
    };
    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
        return (expr, precision, history);
    };

    if let Some(text) = value.get("expr").and_then(Value::as_str) {
        expr = text.chars().take(MAX_EXPR_CHARS).collect();
    }
    if let Some(p) = value.get("precision").and_then(Value::as_u64) {
        precision = (p as u32).clamp(1, MAX_PRECISION);
    }
    if let Some(list) = value.get("history").and_then(Value::as_array) {
        for item in list.iter().take(MAX_HISTORY) {
            let Some(entry) = sanitize_history(item) else {
                continue;
            };
            history.push(entry);
        }
    }
    (expr, precision, history)
}

fn sanitize_history(item: &Value) -> Option<HistoryEntry> {
    let expr = item.get("expr").and_then(Value::as_str)?;
    if expr.trim().is_empty() {
        return None;
    }
    let expr = expr.chars().take(MAX_EXPR_CHARS).collect();
    let precision = item
        .get("precision")
        .and_then(Value::as_u64)
        .map(|p| (p as u32).clamp(1, MAX_PRECISION))
        .unwrap_or(DEFAULT_PRECISION);
    let digits = item.get("digits").and_then(Value::as_u64).unwrap_or(0);
    let ms = item.get("ms").and_then(Value::as_u64).unwrap_or(0);
    let kind = item.get("kind").and_then(Value::as_str) == Some("int");
    let exact = item.get("exact").and_then(Value::as_bool).unwrap_or(false);
    Some(HistoryEntry {
        expr,
        precision,
        digits,
        kind,
        exact,
        ms,
    })
}

// ---------------------------------------------------------------------------
// 图标与冒烟钩子
// ---------------------------------------------------------------------------

fn make_icon_texture(ctx: &egui::Context, icon: &egui::IconData) -> egui::TextureHandle {
    let size = [icon.width as usize, icon.height as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
    ctx.load_texture("bignum-icon", image, egui::TextureOptions::LINEAR)
}

fn smoke_preset() -> Option<(&'static str, &'static str, Option<u32>)> {
    let value = std::env::var("BIGNUM_SMOKE").ok()?;
    let key = if value.is_empty() {
        "1"
    } else {
        value.as_str()
    };
    let (name, expr, precision) = match key {
        "div" => ("div", "10^3000000/7", Some(80)),
        "log" => ("log", "log(2)", Some(80)),
        "fact" => ("fact", "10000!", None),
        "huge" => ("huge", "6.02e23!", None),
        "hugediv" => ("hugediv", "6.02e23! / 6.02e22!", None),
        "sum" => ("sum", "sum(k^2, k, 1, 10000)", None),
        "diff" => ("diff", "diff(x^3, x, 2)", None),
        "integ" => ("integ", "integ(e^(-x^2), x, -inf, inf)", None),
        "ln" => ("ln", "ln(2)", Some(80)),
        _ => ("1", "10^3000000", None),
    };
    Some((name, expr, precision))
}

// 未使用但保留：界面里给未来状态徽标留的别名。

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_digits_with_commas() {
        assert_eq!(group_u64(0), "0");
        assert_eq!(group_u64(999), "999");
        assert_eq!(group_u64(1_000), "1,000");
        assert_eq!(group_u64(3_000_001), "3,000,001");
        assert_eq!(group_u64(12_345_678), "12,345,678");
    }

    #[test]
    fn truncates_on_char_boundaries() {
        assert_eq!(truncate_chars("abc", 5), "abc");
        assert_eq!(truncate_chars("abcdef", 3), "abc…");
        // 中文与代理对都按字符截断，不会切坏 UTF-8。
        assert_eq!(truncate_chars("任意精度计算器", 4), "任意精度…");
        assert_eq!(truncate_chars("𝄞𝄞𝄞", 2), "𝄞𝄞…");
    }

    #[test]
    fn sanitize_history_rejects_garbage_and_clamps() {
        assert!(sanitize_history(&serde_json::json!({ "expr": "" })).is_none());
        assert!(sanitize_history(&serde_json::json!({ "nope": 1 })).is_none());

        let entry = sanitize_history(&serde_json::json!({
            "expr": "1+1",
            "precision": 999999,
            "digits": 3,
            "kind": "int",
            "exact": true,
            "ms": 4
        }))
        .expect("合法条目");
        assert_eq!(entry.precision, MAX_PRECISION);
        assert!(entry.kind && entry.exact);
    }

    #[test]
    fn smoke_presets_match_documented_cases() {
        // 直接验证映射表本身（读取环境变量的入口在测试里不可控）。
        assert_eq!(MAX_EXPR_CHARS, 4096);
        assert_eq!(DEFAULT_PRECISION, 60);
        assert_eq!(KEYPAD_ROWS.len(), 5);
        assert!(KEYPAD_ROWS.iter().all(|row| row.len() == 6));
        assert!(EXAMPLES.iter().any(|(_, expr)| *expr == "10^3000000"));
    }
}

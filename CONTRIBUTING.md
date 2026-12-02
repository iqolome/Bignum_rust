# 贡献指南（Contributing）

感谢你愿意改进 BIGNUM！本项目以 **MIT** 许可证开源，欢迎 issue 与 pull request。

## 行为准则

- 保持友善、就事论事；技术分歧用数据和复现步骤说话。
- 不接受任何形式的骚扰、歧视或人身攻击。

## 开发环境

| 项目 | 要求 |
|---|---|
| 操作系统 | Windows 10/11 x64（当前仅支持 Windows） |
| Rust | 1.99.0（见 `rust-toolchain.toml`；egui/eframe 0.38 要求 ≥ 1.95） |
| 工具链 | MSVC（rustup 默认 `stable-x86_64-pc-windows-msvc` 即可） |
| Windows SDK | 可选；提供 `rc.exe` 才能把 `static/bignum.ico` 写入 exe（缺失时构建仍成功，只打警告） |
| 其他 | 不需要 GMP / CMake / Node.js / WebView2 |

```powershell
git clone https://github.com/lcr12512/Bignum_calc_in_rust.git
cd bignumcalc
cargo run --release      # 开发运行
cargo test               # 引擎与外壳单元测试
```

> `static/IonCalculator.png` 是应用图标源图，`static/bignum.ico` 由它生成并由 `build.rs` 写入 exe 资源；
> 替换图标时请同时更新两者，并保持 PNG 为方形、alpha 通道完整。

## 提交前自检

请在提交 PR 前本地跑通以下命令（CI 也会跑同样的检查）：

```powershell
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

## PR 要求

1. 一个 PR 只做一件事，标题用中文或英文均可，建议遵循 `类型: 简述`（如 `fix: 修复 sum 边界溢出`）。
2. 涉及计算语义的改动必须新增或更新 `src/engine.rs` 中的单元测试，并说明数学依据。
3. 涉及 UI 的改动请附截图，并确认键盘操作、焦点态与窄窗口（900×620）布局未被破坏。
4. 不要提交 `target/`、`dist/`、exe、zip 等产物（已在 `.gitignore` 中忽略）。
5. 提交即表示你同意以 **MIT** 许可证授权你的贡献（inbound = outbound）。

## 报告问题

- 功能缺陷请使用 **Bug report** 模板，附表达式、期望结果、实际结果与「有效数字」设置。
- 安全问题请勿公开 issue，按 `SECURITY.md` 的流程私下报告。

## 分支与发布

- `main` 为稳定分支，通过 PR 合入。
- 版本遵循语义化版本（SemVer）；打 `vX.Y.Z` 标签会自动触发 Release 工作流。

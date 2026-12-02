//! 把应用图标与版本信息写入 Windows PE 资源。
//!
//! 图标来自 `static/bignum.ico`（由 `static/IonCalculator.png` 生成的多尺寸 ICO）。
//! 写入失败时只发出 cargo 警告、不中断构建：缺少 `rc.exe` 的开发机仍可编译运行，
//! 只是资源管理器里的 exe 文件图标会退回默认图标。

fn main() {
    println!("cargo:rerun-if-changed=static/bignum.ico");

    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("static/bignum.ico");
        resource.set("FileDescription", "BIGNUM · 任意精度大数计算器");
        resource.set("ProductName", "BIGNUM");
        resource.set("OriginalFilename", "bignumcalc.exe");
        resource.set("LegalCopyright", "MIT License");

        if let Err(error) = resource.compile() {
            println!("cargo:warning=写入 exe 图标资源失败（不影响程序运行）：{error}");
        }
    }
}

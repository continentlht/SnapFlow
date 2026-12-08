fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.set("ProductName", "SnapFlow");
        res.set("FileDescription", "SnapFlow 截图录屏工具");
        res.set("LegalCopyright", "MIT License");
        res.compile().expect("compile resources");
    }
}

fn main() {
    if let Err(e) = slint_build::compile("ui/main.slint") {
        panic!("slint 编译失败：{e}");
    }
}
fn main() {
    let mut res = winresource::WindowsResource::new();
    res.set_icon("../icon.ico");
    res.compile().expect("아이콘 리소스 컴파일 실패");
}

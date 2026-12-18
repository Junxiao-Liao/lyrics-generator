fn main() {
    println!("cargo:rerun-if-changed=packaging-icons/icon.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon_with_id("packaging-icons/icon.ico", "1");
        resource.set("ProductName", "Lyrics Generator");
        resource.set("FileDescription", "Lyrics Generator");
        resource
            .compile()
            .expect("failed to compile Windows icon resource");
    }
}

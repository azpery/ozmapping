// Intègre l'icône de l'app dans l'exécutable Windows, et le portrait du visage s'il est là.
fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Le portrait n'est pas dans le dépôt : sans lui, l'app se construit sans portrait fourni.
    println!("cargo:rerun-if-changed=assets/face");
    println!("cargo::rustc-check-cfg=cfg(oz_portrait)");
    if std::path::Path::new("assets/face/portrait.jpg").exists() {
        println!("cargo:rustc-cfg=oz_portrait");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "OZ Mapping");
        res.set("FileDescription", "OZ Mapping");
        res.compile().expect("ressources Windows (icône)");
    }
}

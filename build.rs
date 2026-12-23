//! Adds the icon and the version to the properties of the programs.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // The programs work without it, so a missing resource compiler doesn't stop the build.
    let mut resource = winresource::WindowsResource::new();
    if let Err(error) = resource.set_icon("assets/icon.ico").compile() {
        println!("cargo:warning=the programs get no icon and no version: {error}");
    }
}

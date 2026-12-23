//! Adds the version to the properties of the programs.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The programs work without it, so a missing resource compiler doesn't stop the build.
    if let Err(error) = winresource::WindowsResource::new().compile() {
        println!("cargo:warning=the programs get no version information: {error}");
    }
}

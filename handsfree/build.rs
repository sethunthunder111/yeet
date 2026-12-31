/// Windows gives the program its package's identity by the names in here. They must be the same as in package/AppxManifest.xml.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly manifestVersion="1.0" xmlns="urn:schemas-microsoft-com:asm.v1">
  <assemblyIdentity version="1.0.0.0" name="Yeet.Calls"/>
  <msix xmlns="urn:schemas-microsoft-com:msix.v1" publisher="CN=Yeet calls" packageName="Yeet.Calls" applicationId="Calls"/>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security></trustInfo>
</assembly>
"#;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let f = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("calls.manifest");
        std::fs::write(&f, MANIFEST).unwrap();
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", f.display());
        println!("cargo:rustc-link-arg-bins=/MANIFESTUAC:NO");
    }
}

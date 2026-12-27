//! Puts the Setup.exe that vpk made (`VUNA_SETUP_PAYLOAD`, an absolute path) into this program.
//! Without it, as in a normal build of the workspace, the program is complete but empty.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../assets/logo/app/icon.ico");
    println!("cargo::rerun-if-env-changed=VUNA_SETUP_PAYLOAD");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let payload = match std::env::var("VUNA_SETUP_PAYLOAD") {
        Ok(path) if !path.is_empty() => {
            println!("cargo::rerun-if-changed={path}");
            path
        }
        _ => {
            let empty = out.join("empty");
            std::fs::write(&empty, []).expect("writing the empty payload");
            empty.display().to_string()
        }
    };
    println!("cargo::rustc-env=VUNA_SETUP_PAYLOAD_FILE={payload}");

    #[cfg(windows)]
    {
        // The same reserve as vuna's own: making a window takes more than the usual 1 MB.
        let stack = 8 * 1024 * 1024;
        match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => println!("cargo::rustc-link-arg-bins=/STACK:{stack}"),
            _ => println!("cargo::rustc-link-arg-bins=-Wl,--stack,{stack}"),
        }
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/logo/app/icon.ico");
        res.set("ProductName", "vuna");
        res.set("FileDescription", "vuna Setup");
        // Windows would otherwise guess from the name "Setup" that it needs an administrator.
        res.set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<trustInfo xmlns="urn:schemas-microsoft-com:asm.v3"><security><requestedPrivileges>
<requestedExecutionLevel level="asInvoker" uiAccess="false"/>
</requestedPrivileges></security></trustInfo>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application>
<supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
</application></compatibility>
</assembly>"#,
        );
        res.compile().expect("embedding the icon failed");
    }
}

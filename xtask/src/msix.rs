//! `cargo xtask msix <folder>`: the package for the Microsoft Store, around the files of a Windows
//! release (vuna.exe and the DLLs beside it).
//!
//! The Store signs the package itself, so nobody who installs vuna from it meets SmartScreen. The
//! package made here is not signed: Windows installs it only after somebody did that.
//!
//! The name and the publisher have to be the ones Partner Center gave the app (Product identity).
//! They come from the environment ([`Identity::from_env`]); without them the package gets names of
//! its own, good for trying it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::icons::Masters;
use crate::util::repo_root;

/// What of a release folder does not go in: Velopack's updater, its list and its launcher. The
/// Store updates its copies, and vuna finds nothing to update without them.
const LEFT_OUT: [&str; 3] = ["Squirrel.exe", "sq.version", "vuna_ExecutionStub.exe"];

struct Identity {
    /// Package/Identity/Name
    name: String,
    /// Package/Identity/Publisher, a `CN=` name
    publisher: String,
    /// Package/Properties/PublisherDisplayName
    publisher_name: String,
    /// Package/Properties/DisplayName, a name reserved for the app
    app_name: String,
}

impl Identity {
    fn from_env() -> Result<Self> {
        let get = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
        let given = [
            "STORE_IDENTITY_NAME",
            "STORE_PUBLISHER",
            "STORE_PUBLISHER_NAME",
            "STORE_APP_NAME",
        ]
        .map(get);
        match given {
            [
                Some(name),
                Some(publisher),
                Some(publisher_name),
                Some(app_name),
            ] => Ok(Identity {
                name,
                publisher,
                publisher_name,
                app_name,
            }),
            [None, None, None, None] => {
                println!("no STORE_* names: a package for trying it, not for the Store");
                Ok(Identity {
                    name: "vuna.test".into(),
                    publisher: "CN=vuna test".into(),
                    publisher_name: "vuna test".into(),
                    app_name: "vuna".into(),
                })
            }
            _ => bail!(
                "STORE_IDENTITY_NAME, STORE_PUBLISHER, STORE_PUBLISHER_NAME and STORE_APP_NAME go together: set all or none"
            ),
        }
    }
}

pub fn run(args: Vec<String>) -> Result<()> {
    let [folder] = args.as_slice() else {
        bail!("usage: cargo xtask msix <folder with vuna.exe>");
    };
    let folder = Path::new(folder);
    if !folder.join("vuna.exe").is_file() {
        bail!("no vuna.exe in {}", folder.display());
    }
    let root = repo_root();
    let work = root.join("target").join("msix");
    if work.exists() {
        fs::remove_dir_all(&work)?;
    }
    let tree = work.join("vuna");
    fs::create_dir_all(&tree)?;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        if entry.file_type()?.is_file() && !LEFT_OUT.iter().any(|l| name == *l) {
            fs::copy(entry.path(), tree.join(&name))
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    let version = store_version(&crate::dist::workspace_version(&root)?)?;
    fs::write(
        tree.join("AppxManifest.xml"),
        manifest(&Identity::from_env()?, &version),
    )?;
    write_logos(&root, &tree.join("Assets"))?;

    // The index by which Windows finds the logo of the right size.
    let config = work.join("priconfig.xml");
    sdk_tool(
        "makepri.exe",
        &[
            "createconfig".as_ref(),
            "/cf".as_ref(),
            config.as_os_str(),
            "/dq".as_ref(),
            "en-US".as_ref(),
            "/o".as_ref(),
        ],
    )?;
    let manifest_path = tree.join("AppxManifest.xml");
    let pri = tree.join("resources.pri");
    sdk_tool(
        "makepri.exe",
        &[
            "new".as_ref(),
            "/pr".as_ref(),
            tree.as_os_str(),
            "/cf".as_ref(),
            config.as_os_str(),
            "/mn".as_ref(),
            manifest_path.as_os_str(),
            "/of".as_ref(),
            pri.as_os_str(),
            "/o".as_ref(),
        ],
    )?;
    let out = work.join("vuna-win-Store.msix");
    sdk_tool(
        "makeappx.exe",
        &[
            "pack".as_ref(),
            "/d".as_ref(),
            tree.as_os_str(),
            "/p".as_ref(),
            out.as_os_str(),
            "/o".as_ref(),
        ],
    )?;
    println!("built {} ({version})", out.display());
    Ok(())
}

/// The Store keeps the fourth number for itself and refuses a first number of 0, so the first one
/// is vuna's plus one: 0.1.2 is 1.1.2.0, and 1.0.0 will be 2.0.0.0. Never change this back, or
/// the copies already installed would be newer than the next release.
fn store_version(version: &str) -> Result<String> {
    let parts: Vec<u16> = version
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .with_context(|| format!("{version} is not three numbers"))?;
    let [major, minor, patch] = parts[..] else {
        bail!("{version} is not three numbers");
    };
    Ok(format!("{}.{minor}.{patch}.0", major + 1))
}

fn write_logos(root: &Path, dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)?;
    let masters = Masters::load(&root.join("assets/logo/app"))?;
    let save = |size: u32, canvas: u32, name: &str| -> Result<()> {
        masters
            .render_centred(size, canvas)?
            .save_png(dir.join(name))
            .with_context(|| format!("writing {name}"))
    };
    save(50, 50, "StoreLogo.png")?;
    save(44, 44, "Square44x44Logo.png")?;
    save(96, 150, "Square150x150Logo.png")?;
    save(192, 300, "Square150x150Logo.scale-200.png")?;
    // The taskbar and the Start menu's list. "unplated" is without a coloured square behind it.
    for size in [16, 24, 32, 48, 256] {
        for form in ["", "_altform-unplated", "_altform-lightunplated"] {
            save(
                size,
                size,
                &format!("Square44x44Logo.targetsize-{size}{form}.png"),
            )?;
        }
    }
    Ok(())
}

fn manifest(identity: &Identity, version: &str) -> String {
    let types = |name: &str, extensions: &[&str]| {
        let list: String = extensions
            .iter()
            .map(|e| format!("              <uap:FileType>.{e}</uap:FileType>\n"))
            .collect();
        format!(
            r#"        <uap:Extension Category="windows.fileTypeAssociation">
          <uap3:FileTypeAssociation Name="{name}" MultiSelectModel="Player">
            <uap:SupportedFileTypes>
{list}            </uap:SupportedFileTypes>
          </uap3:FileTypeAssociation>
        </uap:Extension>
"#
        )
    };
    // The kinds vuna registers for on Linux too.
    let associations: String = vuna_core::kinds::REGISTERED
        .iter()
        .map(|k| types(k.name, k.extensions))
        .collect();
    let name = xml(&identity.name);
    let publisher = xml(&identity.publisher);
    let app_name = xml(&identity.app_name);
    let publisher_name = xml(&identity.publisher_name);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Package
  xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10"
  xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10"
  xmlns:uap3="http://schemas.microsoft.com/appx/manifest/uap/windows10/3"
  xmlns:desktop="http://schemas.microsoft.com/appx/manifest/desktop/windows10"
  xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities"
  IgnorableNamespaces="uap uap3 desktop rescap">
  <Identity Name="{name}" Publisher="{publisher}" Version="{version}" ProcessorArchitecture="x64" />
  <Properties>
    <DisplayName>{app_name}</DisplayName>
    <PublisherDisplayName>{publisher_name}</PublisherDisplayName>
    <Logo>Assets\StoreLogo.png</Logo>
  </Properties>
  <Dependencies>
    <TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.19041.0" MaxVersionTested="10.0.26100.0" />
  </Dependencies>
  <Resources>
    <Resource Language="en-US" />
    <Resource Language="ja-JP" />
  </Resources>
  <Applications>
    <Application Id="vuna" Executable="vuna.exe" EntryPoint="Windows.FullTrustApplication">
      <uap:VisualElements DisplayName="{app_name}" Description="Watch, browse and edit your own videos and photos" BackgroundColor="transparent" Square150x150Logo="Assets\Square150x150Logo.png" Square44x44Logo="Assets\Square44x44Logo.png" />
      <Extensions>
        <uap3:Extension Category="windows.appExecutionAlias" Executable="vuna.exe" EntryPoint="Windows.FullTrustApplication">
          <uap3:AppExecutionAlias>
            <desktop:ExecutionAlias Alias="vuna.exe" />
          </uap3:AppExecutionAlias>
        </uap3:Extension>
{associations}      </Extensions>
    </Application>
  </Applications>
  <Capabilities>
    <rescap:Capability Name="runFullTrust" />
  </Capabilities>
</Package>
"#
    )
}

fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

fn sdk_tool(tool: &str, args: &[&std::ffi::OsStr]) -> Result<()> {
    crate::util::run(Command::new(find_sdk_tool(tool)?).args(args))
}

/// The newest `tool` of the Windows SDKs installed.
fn find_sdk_tool(tool: &str) -> Result<PathBuf> {
    let bin = std::env::var_os("ProgramFiles(x86)")
        .map(|p| PathBuf::from(p).join("Windows Kits/10/bin"))
        .context("the Windows SDK is needed: run this on Windows")?;
    let mut found: Vec<PathBuf> = fs::read_dir(&bin)
        .with_context(|| format!("no Windows SDK in {}", bin.display()))?
        .filter_map(|e| Some(e.ok()?.path().join("x64").join(tool)))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found
        .pop()
        .with_context(|| format!("no {tool} in {}", bin.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_store_version_starts_at_one_and_keeps_the_order() {
        assert_eq!(store_version("0.1.2").unwrap(), "1.1.2.0");
        assert_eq!(store_version("1.0.0").unwrap(), "2.0.0.0");
        assert!(store_version("0.1").is_err());
        assert!(store_version("0.2.0-beta").is_err());
    }

    #[test]
    fn the_manifest_has_the_identity_and_the_file_types() {
        let identity = Identity {
            name: "1234.vuna".into(),
            publisher: "CN=ABCD".into(),
            publisher_name: "A & B".into(),
            app_name: "vuna player".into(),
        };
        let text = manifest(&identity, "1.1.2.0");
        assert!(
            text.contains(r#"Name="1234.vuna" Publisher="CN=ABCD" Version="1.1.2.0""#),
            "{text}"
        );
        assert!(text.contains("<DisplayName>vuna player</DisplayName>"));
        assert!(text.contains("<PublisherDisplayName>A &amp; B</PublisherDisplayName>"));
        for ext in ["mp4", "jpg"] {
            assert!(text.contains(&format!("<uap:FileType>.{ext}</uap:FileType>")));
        }
    }
}

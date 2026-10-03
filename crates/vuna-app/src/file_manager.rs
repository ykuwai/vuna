//! Which file manager the labels name ("Show in Explorer", "Show in Finder", "Show in file
//! manager"). The words are in `ui/filemanager.slint`; this says which of them applies. To add a
//! platform, give it a code here and a branch there.

/// The code `FileManager.os` takes for the platform named `os` (a value of
/// `std::env::consts::OS`).
pub fn code_for(os: &str) -> i32 {
    match os {
        "macos" => 1,
        "windows" => 2,
        _ => 0,
    }
}

/// The code for the platform vuna runs on.
pub fn os_code() -> i32 {
    code_for(std::env::consts::OS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_platform_names_its_own_file_manager() {
        assert_eq!(code_for("windows"), 2);
        assert_eq!(code_for("macos"), 1);
        assert_eq!(code_for("linux"), 0);
        assert_eq!(code_for("freebsd"), 0);
        assert_eq!(os_code(), code_for(std::env::consts::OS));
    }
}

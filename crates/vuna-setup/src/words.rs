//! What the window says, in the languages vuna speaks. Few enough to keep here: the installer
//! does not carry vuna's translations.

pub struct Words {
    pub font: &'static str,
    pub installing: &'static str,
    pub updating: &'static str,
    pub wait: &'static str,
    pub installed: &'static str,
    pub updated: &'static str,
    /// Where to find vuna from now on.
    pub find_it: &'static str,
    pub kept: &'static str,
    pub open: &'static str,
    pub same: &'static str,
    pub same_detail: &'static str,
    pub again: &'static str,
    /// `{}` is the version that is here.
    pub newer: &'static str,
    pub newer_detail: &'static str,
    pub go_back: &'static str,
    pub running: &'static str,
    pub running_detail: &'static str,
    pub close_and_go_on: &'static str,
    pub cancel: &'static str,
    pub failed: &'static str,
    pub failed_detail: &'static str,
    pub retry: &'static str,
    pub show_log: &'static str,
}

const ENGLISH: Words = Words {
    font: "Segoe UI",
    installing: "Installing vuna",
    updating: "Updating vuna",
    wait: "This takes a moment.",
    installed: "vuna is installed",
    updated: "vuna is up to date",
    find_it: "Next time, open it from the Start menu or the desktop.",
    kept: "Your library and settings are as they were.",
    open: "Open vuna",
    same: "This vuna is already installed",
    same_detail: "You can open it right away. If it does not work well, install it again: your library and settings stay.",
    again: "Install again",
    newer: "A newer vuna is installed ({})",
    newer_detail: "There is no need to install this one. If you go back to it, your library and settings stay.",
    go_back: "Install the older one",
    running: "vuna is open",
    running_detail: "It has to close for the installation. What is playing stops.",
    close_and_go_on: "Close vuna and go on",
    cancel: "Cancel",
    failed: "vuna could not be installed",
    failed_detail: "What was there before is still there. Restarting the PC and trying again may help.",
    retry: "Try again",
    show_log: "Show the log",
};

const JAPANESE: Words = Words {
    font: "Yu Gothic UI",
    installing: "vuna をインストールしています",
    updating: "vuna を更新しています",
    wait: "少しお待ちください。",
    installed: "vuna をインストールしました",
    updated: "vuna を更新しました",
    find_it: "次からは、スタートメニューかデスクトップから開けます。",
    kept: "ライブラリと設定はそのままです。",
    open: "vuna を開く",
    same: "この vuna はもう入っています",
    same_detail: "すぐに開けます。調子が悪いときは入れ直せます。\nライブラリと設定は残ります。",
    again: "入れ直す",
    newer: "新しい vuna が入っています（{}）",
    newer_detail: "このインストールは必要ありません。\n古い版に戻しても、ライブラリと設定は残ります。",
    go_back: "古い版に戻す",
    running: "vuna が開いています",
    running_detail: "続けるには、vuna を閉じる必要があります。\n再生中のものは止まります。",
    close_and_go_on: "vuna を閉じて続ける",
    cancel: "キャンセル",
    failed: "vuna をインストールできませんでした",
    failed_detail: "前からあったものは残っています。\nPC を再起動してから、もう一度お試しください。",
    retry: "もう一度",
    show_log: "記録を見る",
};

const SPANISH: Words = Words {
    font: "Segoe UI",
    installing: "Instalando vuna",
    updating: "Actualizando vuna",
    wait: "Tarda un momento.",
    installed: "vuna está instalado",
    updated: "vuna está actualizado",
    find_it: "La próxima vez, ábrelo desde el menú Inicio o el escritorio.",
    kept: "Tu biblioteca y tus ajustes siguen como estaban.",
    open: "Abrir vuna",
    same: "Este vuna ya está instalado",
    same_detail: "Puedes abrirlo ahora mismo. Si no funciona bien, instálalo de nuevo: tu biblioteca y tus ajustes se conservan.",
    again: "Instalar de nuevo",
    newer: "Hay un vuna más nuevo instalado ({})",
    newer_detail: "No hace falta instalar este. Si vuelves a él, tu biblioteca y tus ajustes se conservan.",
    go_back: "Instalar el anterior",
    running: "vuna está abierto",
    running_detail: "Hay que cerrarlo para continuar. Lo que se esté reproduciendo se detendrá.",
    close_and_go_on: "Cerrar vuna y continuar",
    cancel: "Cancelar",
    failed: "No se pudo instalar vuna",
    failed_detail: "Lo que había antes sigue ahí. Reinicia el PC y vuelve a intentarlo.",
    retry: "Reintentar",
    show_log: "Ver el registro",
};

/// The words for the first of the system's languages (such as `ja-JP`) that vuna speaks.
pub fn words(languages: impl IntoIterator<Item = String>) -> &'static Words {
    for language in languages {
        match language.split(['-', '_']).next() {
            Some("ja") => return &JAPANESE,
            Some("es") => return &SPANISH,
            Some("en") => return &ENGLISH,
            _ => {}
        }
    }
    &ENGLISH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_known_language_is_used() {
        let of = |languages: &[&str]| words(languages.iter().map(|&l| l.to_owned())).open;
        assert_eq!(of(&["ja-JP", "en-US"]), JAPANESE.open);
        assert_eq!(of(&["fr-FR", "es-MX"]), SPANISH.open);
        assert_eq!(of(&["fr-FR"]), ENGLISH.open);
        assert_eq!(of(&[]), ENGLISH.open);
    }
}

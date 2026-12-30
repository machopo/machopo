//! What a program's `.desktop` file says of it (freedesktop.org's Desktop
//! Entry Specification), on the systems whose desktops know programs by those.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The one file of `id` that counts: the user's before the system's.
pub struct DesktopEntry(String);

impl DesktopEntry {
    /// The program that desktops call `id` (`org.gnome.Calculator.desktop`), of
    /// those installed in `data_dirs`; none if it isn't there anymore.
    pub fn find(id: &str, data_dirs: &[PathBuf]) -> Option<Self> {
        if Path::new(id).file_name()? != id {
            return None;
        }
        // `vendor/program.desktop` is called `vendor-program.desktop`.
        let in_folder = id.replacen('-', "/", 1);
        let entry = data_dirs.iter().find_map(|dir| {
            let read = |name: &str| std::fs::read(dir.join("applications").join(name)).ok();
            read(id).or_else(|| read(&in_folder))
        })?;
        let entry = Self(String::from_utf8_lossy(&entry).into_owned());
        // Its user took it away, though the system has it.
        (entry.value("Hidden").as_deref() != Some("true")).then_some(entry)
    }

    /// What the program is called in the first of `languages` that it has a name
    /// in, or in none.
    pub fn name(&self, languages: &[String]) -> Option<String> {
        languages
            .iter()
            .find_map(|language| self.value(&format!("Name[{language}]")))
            .or_else(|| self.value("Name"))
            .filter(|name| !name.is_empty())
    }

    /// Of `key` in the group that says what the program is: others are of what
    /// else it can do.
    fn value(&self, key: &str) -> Option<String> {
        let mut lines = self.0.lines().map(str::trim);
        lines.find(|line| *line == "[Desktop Entry]")?;
        let value = lines
            .take_while(|line| !line.starts_with('['))
            .filter_map(|line| line.split_once('='))
            .find(|(of, _)| of.trim_end() == key)?
            .1;
        Some(unescaped(value.trim_start()))
    }
}

/// `value` as it is meant, whose spaces and lines may be written as `\s` and `\n`.
fn unescaped(value: &str) -> String {
    let mut chars = value.chars();
    let mut meant = String::with_capacity(value.len());
    while let Some(char) = chars.next() {
        meant.push(match char {
            '\\' => match chars.next() {
                Some('s') => ' ',
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some(other) => other,
                None => char,
            },
            char => char,
        });
    }
    meant
}

/// Where programs are installed, those that count more first, by what `var` says
/// of the environment (the XDG Base Directory Specification).
pub fn data_dirs(var: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let set = |name| var(name).filter(|value| !value.is_empty());
    let home = set("XDG_DATA_HOME").map(PathBuf::from);
    let home = home.or_else(|| Some(Path::new(&set("HOME")?).join(".local/share")));
    let system = set("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let system: Vec<_> = std::env::split_paths(&system).collect();
    // One that isn't absolute is to be passed over.
    let dirs = home.into_iter().chain(system);
    dirs.filter(|dir| dir.is_absolute()).collect()
}

/// The languages to look for a name in, by what `var` says of the environment:
/// for `sr_RS.UTF-8@latin` these are `sr_RS@latin`, `sr_RS`, `sr@latin` and `sr`.
pub fn languages(var: impl Fn(&str) -> Option<OsString>) -> Vec<String> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| var(name)?.into_string().ok())
        .find(|locale| !locale.is_empty())
        .unwrap_or_default();
    let (locale, modifier) = match locale.split_once('@') {
        Some((locale, modifier)) => (locale, Some(modifier)),
        None => (locale.as_str(), None),
    };
    let locale = locale.split('.').next().unwrap_or_default();
    let language = locale.split('_').next().unwrap_or_default();
    if matches!(locale, "" | "C" | "POSIX") {
        return Vec::new();
    }
    let mut languages = Vec::new();
    for of in [locale, language] {
        languages.extend(modifier.map(|modifier| format!("{of}@{modifier}")));
        languages.push(of.to_owned());
    }
    languages.dedup();
    languages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(lines: &[&str]) -> DesktopEntry {
        DesktopEntry(lines.join("\n"))
    }

    fn name(entry: &DesktopEntry, languages: &[&str]) -> Option<String> {
        let languages: Vec<_> = languages.iter().map(|&of| of.to_owned()).collect();
        entry.name(&languages)
    }

    #[test]
    fn a_program_is_called_what_its_user_reads() {
        let help = entry(&[
            "# Name=not this",
            "[Other]",
            "Name=Nor this",
            "[Desktop Entry]",
            "GenericName=Nor that",
            "Name[zh_TW]=求助",
            "Name[ja] = ヘルプ",
            "Name=Help",
            "Name=Later",
            "[Desktop Action new-window]",
            "Name=New Window",
            "Name[de]=Neues Fenster",
        ]);
        let called = |languages: &[&str]| name(&help, languages).unwrap();
        assert_eq!(called(&["zh_TW", "zh"]), "求助");
        assert_eq!(called(&["ja_JP", "ja"]), "ヘルプ");
        assert_eq!(called(&["de"]), "Help");
        assert_eq!(called(&[]), "Help");
    }

    #[test]
    fn a_name_is_as_it_is_meant() {
        let called = |value| name(&entry(&["[Desktop Entry]", value]), &[]);
        assert_eq!(called(r"Name=\sA\sB\\s\tC").as_deref(), Some(" A B\\s\tC"));
        assert_eq!(called(r"Name=1\n2\r3\;4\").as_deref(), Some("1\n2\r3;4\\"));
        assert_eq!(called("Name=a=b").as_deref(), Some("a=b"));
        assert_eq!(called("Name="), None);
        assert_eq!(called("Exec=a"), None);
        assert_eq!(name(&entry(&["Name=a"]), &[]), None);
    }

    #[test]
    fn a_program_is_the_users_before_the_systems() {
        let made = base::ScopedTempDir::new("desktop-entry").unwrap();
        let dirs = [made.path().join("home"), made.path().join("system")];
        let install = |dir: &PathBuf, file: &str, name: &str| {
            let file = dir.join("applications").join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("[Desktop Entry]\n{name}")).unwrap();
        };
        let found = |id| DesktopEntry::find(id, &dirs)?.name(&[]);
        assert_eq!(found("a.desktop"), None);
        install(&dirs[1], "a.desktop", "Name=The system's");
        assert_eq!(found("a.desktop").as_deref(), Some("The system's"));
        install(&dirs[0], "a.desktop", "Name=The user's");
        assert_eq!(found("a.desktop").as_deref(), Some("The user's"));
        install(&dirs[0], "a.desktop", "Name=None\nHidden=true");
        assert_eq!(found("a.desktop"), None);

        install(&dirs[1], "kde/mail-reader.desktop", "Name=In a folder");
        let in_folder = found("kde-mail-reader.desktop");
        assert_eq!(in_folder.as_deref(), Some("In a folder"));
        // An id is no path.
        assert_eq!(found("kde/mail-reader.desktop"), None);
        assert_eq!(found("../applications/kde-mail-reader.desktop"), None);
        assert_eq!(found(""), None);
    }

    /// What an environment of `vars` says.
    fn of<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        |name| Some(vars.iter().find(|var| var.0 == name)?.1.into())
    }

    #[test]
    fn programs_are_where_the_environment_says() {
        let dirs = |vars: &[(&str, &str)]| -> Vec<String> {
            let dirs = data_dirs(of(vars)).into_iter();
            dirs.map(|dir| dir.into_os_string().into_string().unwrap())
                .collect()
        };
        let system = ["/usr/local/share", "/usr/share"];
        assert_eq!(dirs(&[]), system);
        let home = ("HOME", "/home/a");
        let expected = ["/home/a/.local/share", system[0], system[1]];
        assert_eq!(dirs(&[home]), expected);
        let unset = [home, ("XDG_DATA_HOME", ""), ("XDG_DATA_DIRS", "")];
        assert_eq!(dirs(&unset), expected);
        let set = [home, ("XDG_DATA_HOME", "/d"), ("XDG_DATA_DIRS", "/a:b::/c")];
        assert_eq!(dirs(&set), ["/d", "/a", "/c"]);
    }

    #[test]
    fn a_locale_is_the_languages_it_is_made_of() {
        let of = |vars: &[(&str, &str)]| languages(of(vars));
        assert_eq!(of(&[("LANG", "zh_TW.UTF-8")]), ["zh_TW", "zh"]);
        let serbian = ["sr_RS@latin", "sr_RS", "sr@latin", "sr"];
        assert_eq!(of(&[("LANG", "sr_RS.UTF-8@latin")]), serbian);
        assert_eq!(of(&[("LANG", "eo")]), ["eo"]);
        for none in ["C", "C.UTF-8", "POSIX", ""] {
            assert!(of(&[("LANG", none)]).is_empty(), "{none:?}");
        }
        assert!(of(&[]).is_empty());
        let all = [("LANG", "de"), ("LC_MESSAGES", "fr"), ("LC_ALL", "ja")];
        assert_eq!(of(&all), ["ja"]);
        assert_eq!(of(&all[..2]), ["fr"]);
        assert_eq!(of(&[("LANG", "de"), ("LC_ALL", "")]), ["de"]);
    }
}

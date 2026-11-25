//! Filesystem completion runs on the background executor, never in UI rendering.

use std::{
    io,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub text: String,
    pub label: String,
}

pub fn complete(input: &str, open_field: bool) -> io::Result<Vec<Candidate>> {
    complete_at(
        input,
        open_field,
        &std::env::current_dir()?,
        std::env::var_os("HOME").map(PathBuf::from).as_deref(),
    )
}

fn complete_at(
    input: &str,
    open_field: bool,
    cwd: &Path,
    home: Option<&Path>,
) -> io::Result<Vec<Candidate>> {
    if !open_field && !input.contains(char::is_whitespace) {
        return Ok(crate::controls::COMMANDS
            .iter()
            .filter(|name| name.starts_with(input))
            .map(|name| Candidate {
                text: if *name == "open" {
                    "open ".into()
                } else {
                    name.to_string()
                },
                label: format!(":{name}"),
            })
            .collect());
    }
    let (prefix, argument) = if open_field {
        (String::new(), input)
    } else {
        let Some((verb, rest)) = input.split_once(char::is_whitespace) else {
            return Ok(Vec::new());
        };
        if !matches!(verb, "open" | "o") {
            return Ok(Vec::new());
        }
        (format!("{verb} "), rest.trim_start())
    };
    let quote = argument.chars().next().filter(|c| *c == '\'' || *c == '"');
    let argument = if let Some(quote) = quote {
        let inner = &argument[1..];
        inner.strip_suffix(quote).unwrap_or(inner)
    } else {
        argument
    };
    let argument = if argument == "~" { "~/" } else { argument };
    let (parent, fragment) = argument
        .rsplit_once('/')
        .map(|(p, f)| (format!("{p}/"), f))
        .unwrap_or_else(|| (String::new(), argument));
    let directory = if let Some(tail) = parent.strip_prefix("~/") {
        home.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unavailable"))?
            .join(tail)
    } else if Path::new(&parent).is_absolute() {
        PathBuf::from(&parent)
    } else {
        cwd.join(&parent)
    };
    let mut matches = Vec::new();
    for entry in std::fs::read_dir(directory)?.take(20_000) {
        let Ok(entry) = entry else {
            continue;
        };
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with(fragment)
            || name.contains(['\n', '\r'])
            || (name.starts_with('.') && !fragment.starts_with('.'))
        {
            continue;
        }
        // Follow directory symlinks, but never read the document itself.
        let Ok(metadata) = entry.path().metadata() else {
            continue;
        };
        let is_dir = metadata.is_dir();
        let supported = crate::formats::supported(Path::new(name));
        if !is_dir && !(metadata.is_file() && supported) {
            continue;
        }
        let label = format!("{name}{}", if is_dir { "/" } else { "" });
        let text = format!(
            "{prefix}{}{parent}{label}{}",
            quote.map(|c| c.to_string()).unwrap_or_default(),
            if is_dir {
                String::new()
            } else {
                quote.map(|c| c.to_string()).unwrap_or_default()
            }
        );
        matches.push((!is_dir, Candidate { text, label }));
    }
    matches.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    Ok(matches
        .into_iter()
        .take(128)
        .map(|(_, candidate)| candidate)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "tv-complete-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            std::fs::create_dir(path.join("papers")).unwrap();
            for file in [
                "a file.pdf",
                "another.PDF",
                "écrit.pdf",
                "notes.txt",
                ".hidden.pdf",
            ] {
                std::fs::write(path.join(file), b"").unwrap();
            }
            Self(path)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn paths_preserve_spaces_quotes_unicode_and_home() {
        let f = Fixture::new();
        let matches = complete_at("open '~/a f", false, &f.0, Some(&f.0)).unwrap();
        assert_eq!(matches[0].text, "open '~/a file.pdf'");
        let crate::controls::Command::Open(Some(path)) =
            crate::controls::parse(&matches[0].text).unwrap()
        else {
            panic!("not a path");
        };
        assert_eq!(path, "~/a file.pdf");
        assert_eq!(
            complete_at("é", true, &f.0, None).unwrap()[0].text,
            "écrit.pdf"
        );
        assert_eq!(
            complete_at("o ./a f", false, &f.0, None).unwrap()[0].text,
            "o ./a file.pdf"
        );
        let absolute = format!("open {}/a f", f.0.display());
        assert_eq!(
            complete_at(&absolute, false, &f.0, None).unwrap()[0].text,
            format!("open {}/a file.pdf", f.0.display())
        );
    }

    #[test]
    fn directories_come_first_and_unsupported_files_stay_hidden() {
        let f = Fixture::new();
        let matches = complete_at("open ", false, &f.0, None).unwrap();
        assert_eq!(matches[0].text, "open papers/");
        assert_eq!(matches.len(), 4);
        assert_eq!(
            complete_at("open .h", false, &f.0, None).unwrap()[0].text,
            "open .hidden.pdf"
        );
        assert!(complete_at("open missing/", false, &f.0, None).is_err());
        assert!(complete_at("open ~/", false, &f.0, None).is_err());
    }

    #[test]
    fn every_registered_format_is_offered_in_open_completion() {
        let f = Fixture::new();
        for ext in crate::formats::IMAGES
            .iter()
            .copied()
            .chain(["epub", "docx"])
        {
            let name = format!("supported.{}", ext.to_ascii_uppercase());
            std::fs::write(f.0.join(&name), b"").unwrap();
            assert!(
                complete_at("open supported.", false, &f.0, None)
                    .unwrap()
                    .iter()
                    .any(|candidate| candidate.label == name)
            );
        }
    }
    #[test]
    fn command_completion_leaves_open_ready_for_a_path() {
        let f = Fixture::new();
        assert_eq!(
            complete_at("op", false, &f.0, None).unwrap()[0].text,
            "open "
        );
        assert!(
            complete_at("recent arg", false, &f.0, None)
                .unwrap()
                .is_empty()
        );
    }

    #[cfg(unix)]
    #[test]
    fn directory_symlinks_can_be_completed_and_entered() {
        let f = Fixture::new();
        std::os::unix::fs::symlink(f.0.join("papers"), f.0.join("linked")).unwrap();
        std::fs::write(f.0.join("papers/nested.pdf"), b"").unwrap();
        assert_eq!(
            complete_at("open li", false, &f.0, None).unwrap()[0].text,
            "open linked/"
        );
        assert_eq!(
            complete_at("open linked/ne", false, &f.0, None).unwrap()[0].text,
            "open linked/nested.pdf"
        );
    }
}

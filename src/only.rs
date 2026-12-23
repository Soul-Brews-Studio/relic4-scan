//! `--only TEXT` of run and parse, and `only=` of the page's index and check buttons.

/// What `--only` asks for: the whole path of a folder, what is in it; any other text, each path that has it somewhere. So a home
/// is read without the one beside it (.claude-work), and without a backup disk that holds the same path further down.
pub struct Only(Vec<(String, bool)>);

impl Only {
    pub fn new(texts: &[String]) -> Only {
        Only(texts.iter().flat_map(|t| {
            let p = std::path::Path::new(t);
            if !p.is_absolute() || !p.is_dir() {
                return vec![(t.clone(), false)];
            }
            // as it was given, and as the scan can have met it: /tmp is a link to /private/tmp
            let real = std::fs::canonicalize(p).map(|r| r.display().to_string()).unwrap_or_default();
            [t.as_str(), &real].map(|d| (format!("{}/", d.trim_end_matches('/')), true)).to_vec()
        }).collect())
    }

    pub fn takes(&self, path: &str) -> bool {
        self.0.is_empty() || self.0.iter().any(|(t, folder)| if *folder { path.starts_with(t.as_str()) } else { path.contains(t.as_str()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_asks_for_what_is_in_it_and_a_text_for_every_path_with_it() {
        let d = crate::parse::tests::tmp("only");
        let root = std::fs::canonicalize(&d).unwrap().display().to_string();
        let home = format!("{root}/me/.claude");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(format!("{root}/me/.claude-work")).unwrap();
        std::os::unix::fs::symlink(format!("{root}/me"), format!("{root}/link")).unwrap();
        let paths = [format!("{home}/a.jsonl"), format!("{root}/me/.claude-work/b.jsonl"), format!("{root}/disk{home}/c.jsonl")];
        let takes = |only: &[String]| paths.each_ref().map(|p| Only::new(only).takes(p));
        for folder in [home.clone(), format!("{home}/"), format!("{root}/link/.claude")] {
            assert_eq!(takes(std::slice::from_ref(&folder)), [true, false, false], "{folder}");
        }
        assert_eq!(takes(&[]), [true; 3]);
        assert_eq!(takes(&[".claude".into()]), [true; 3]);
        assert_eq!(takes(&[".claude-work".into(), "disk".into()]), [false, true, true]);
        // the home is gone: its path is a text like any other
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(takes(&[format!("{home}/")]), [true, false, true]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn only_the_home_folder_and_what_is_in_it_reads_as_a_tilde() {
        let of = |p: &str| crate::tilde_of("/Users/nat", p);
        assert_eq!([of("/Users/nat"), of("/Users/nat/x"), of("/Users/nat2/x"), of("/disk/Users/nat/x")], ["~", "~/x", "/Users/nat2/x", "/disk/Users/nat/x"]);
        assert_eq!(crate::tilde_of("", "/x"), "/x");
    }
}

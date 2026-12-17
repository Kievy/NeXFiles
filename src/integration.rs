//! Opt-in per-user shell associations. Never replace a third-party override.
use std::io;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use winreg::{HKCU, RegKey, transaction::Transaction};

const FOLDER: &str = r"Directory\shell";
const VERB: &str = r"Directory\shell\NeXFiles\command";
const WIN_E: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command";
#[derive(Clone, Copy)]
pub enum Action {
    Folders,
    Shortcut,
}

fn value(key: &RegKey, name: &str) -> io::Result<Option<String>> {
    match key.get_value(name) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

impl Action {
    fn entries(self) -> io::Result<[(&'static str, &'static str, String); 2]> {
        let exe = std::env::current_exe()?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("Caminho inválido"))?;
        Ok(match self {
            Self::Folders => [
                (VERB, "", format!("\"{exe}\" \"%1\"")),
                (FOLDER, "", "NeXFiles".into()),
            ],
            Self::Shortcut => [
                (WIN_E, "", format!("\"{exe}\"")),
                (WIN_E, "DelegateExecute", String::new()),
            ],
        })
    }
    fn active(self, root: &RegKey) -> io::Result<bool> {
        for (path, name, expected) in self.entries()? {
            if value(&root.open_subkey(path)?, name)?.as_deref() != Some(expected.as_str()) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub fn enabled(self) -> bool {
        HKCU.open_subkey(r"Software\Classes")
            .and_then(|root| self.active(&root))
            .unwrap_or(false)
    }
    fn change(self, root: &RegKey, on: bool) -> io::Result<()> {
        let txn = Transaction::new()?;
        for (path, name, expected) in self.entries()? {
            let (key, _) = root.create_subkey_transacted(path, &txn)?;
            let existing = value(&key, name)?;
            if on {
                if existing.is_some() {
                    return Err(io::Error::other(
                        "Já existe uma associação personalizada. Ela foi preservada.",
                    ));
                }
                key.set_value(name, &expected)?;
            } else {
                if existing.as_ref() != Some(&expected) {
                    return Err(io::Error::other(
                        "A associação foi alterada por outro programa.",
                    ));
                }
                key.delete_value(name)?;
            }
        }
        if !on {
            let mut path = match self {
                Self::Folders => VERB,
                Self::Shortcut => WIN_E,
            };
            while path != FOLDER && path != "CLSID" {
                let (key, _) = root.create_subkey_transacted(path, &txn)?;
                let info = key.query_info()?;
                if info.values != 0 || info.sub_keys != 0 {
                    break;
                }
                drop(key);
                root.delete_subkey_transacted(path, &txn)?;
                path = path.rsplit_once('\\').unwrap().0;
            }
        }
        txn.commit()
    }
    pub fn apply(self, on: bool) -> io::Result<()> {
        let (root, _) = HKCU.create_subkey(r"Software\Classes")?;
        self.change(&root, on)?;
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        Ok(())
    }
}
pub fn remove() -> i32 {
    let mut result = 0;
    for action in [Action::Folders, Action::Shortcut] {
        if action.enabled() && action.apply(false).is_err() {
            result = 1;
        }
    }
    result
}

#[test]
fn isolated_associations() {
    let path = format!(r"Software\NeXFiles-Test-{}", crate::util::now_nanos());
    let (root, _) = HKCU.create_subkey(&path).unwrap();
    let run = || -> io::Result<()> {
        for action in [Action::Folders, Action::Shortcut] {
            action.change(&root, true)?;
            assert!(action.active(&root)?);
            action.change(&root, false)?;
            assert!(
                root.open_subkey(match action {
                    Action::Folders => VERB,
                    Action::Shortcut => WIN_E,
                })
                .is_err()
            );
        }
        let (key, _) = root.create_subkey(FOLDER)?;
        key.set_value("", &"Other")?;
        assert!(Action::Folders.change(&root, true).is_err());
        assert_eq!(value(&key, "")?.as_deref(), Some("Other"));
        assert!(root.open_subkey(VERB).is_err());
        Ok(())
    };
    let result = run();
    drop(root);
    HKCU.delete_subkey_all(&path).unwrap();
    result.unwrap();
}

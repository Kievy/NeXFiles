//! Opt-in per-user shell associations. Never replace a third-party override.
use std::io;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_FLUSH, SHCNF_IDLIST, SHChangeNotify};
use winreg::{HKCU, RegKey, transaction::Transaction};

const FOLDER: &str = r"Directory\shell";
const DIRECTORY_OPEN: &str = r"Directory\shell\open\command";
const VERB: &str = r"Directory\shell\NeXFiles\command";
const WIN_E: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\opennewwindow\command";
const OPEN: &str = r"Folder\shell\open\command";
const NEW_WINDOW: &str = r"Folder\shell\opennewwindow\command";
const EXPLORE: &str = r"Folder\shell\explore\command";
const WIN_OPEN: &str = r"CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\open\command";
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
    fn entries(self) -> io::Result<Vec<(&'static str, &'static str, String)>> {
        let exe = std::env::current_exe()?;
        let exe = exe
            .to_str()
            .ok_or_else(|| io::Error::other("Caminho inválido"))?;
        Ok(match self {
            Self::Folders => vec![
                (VERB, "", format!("\"{exe}\" \"%1\"")),
                (FOLDER, "", "NeXFiles".into()),
                (OPEN, "", format!("\"{exe}\" --nx-folder \"%1\"")),
                (OPEN, "DelegateExecute", String::new()),
                (EXPLORE, "", format!("\"{exe}\" --nx-folder \"%1\"")),
                (EXPLORE, "DelegateExecute", String::new()),
                (NEW_WINDOW, "", format!("\"{exe}\" --nx-folder \"%1\"")),
                (NEW_WINDOW, "DelegateExecute", String::new()),
                (DIRECTORY_OPEN, "", format!("\"{exe}\" --nx-folder \"%1\"")),
                (DIRECTORY_OPEN, "DelegateExecute", String::new()),
            ],
            Self::Shortcut => vec![
                (WIN_E, "", format!("\"{exe}\"")),
                (WIN_E, "DelegateExecute", String::new()),
                (WIN_OPEN, "", format!("\"{exe}\"")),
                (WIN_OPEN, "DelegateExecute", String::new()),
            ],
        })
    }
    fn legacy(self, root: &RegKey) -> bool {
        self.entries().is_ok_and(|entries| {
            entries.into_iter().take(2).all(|(path, name, expected)| {
                root.open_subkey(path)
                    .and_then(|k| value(&k, name))
                    .ok()
                    .flatten()
                    .as_ref()
                    == Some(&expected)
            })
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
        let legacy = self.legacy(root);
        for (path, name, expected) in self.entries()? {
            let (key, _) = root.create_subkey_transacted(path, &txn)?;
            let existing = value(&key, name)?;
            if on {
                // Older versions may already own some of these commands.
                if legacy && existing.as_ref() == Some(&expected) {
                    continue;
                }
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
            let paths: &[&str] = match self {
                Self::Folders => &[VERB, OPEN, EXPLORE, NEW_WINDOW, DIRECTORY_OPEN],
                Self::Shortcut => &[WIN_E, WIN_OPEN],
            };
            for mut path in paths.iter().copied() {
                while path != FOLDER && path != "CLSID" && path != r"Folder\shell" {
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
        }
        txn.commit()
    }
    // Route the test through Windows instead of starting NeXFiles directly.
    pub fn test(self) -> Result<(), String> {
        use windows::Win32::{
            Foundation::CloseHandle,
            System::Threading::{PROCESS_NAME_WIN32, QueryFullProcessImageNameW},
            UI::{
                Shell::{
                    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
                },
                WindowsAndMessaging::SW_SHOWNORMAL,
            },
        };
        use windows::core::{PCWSTR, w};
        let home = std::env::var_os("USERPROFILE").ok_or("Perfil indisponível")?;
        let folder = crate::shell::wide(std::path::Path::new(&home));
        let (verb, item) = match self {
            Self::Folders => (PCWSTR::null(), PCWSTR(folder.as_ptr())),
            Self::Shortcut => (
                w!("opennewwindow"),
                w!("shell:::{52205fd8-5dfb-447d-801a-d0b52f2e83e1}"),
            ),
        };
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb,
            lpFile: item,
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| e.to_string())?;
        if info.hProcess.is_invalid() {
            return Err("O Windows não informou qual aplicativo abriu. Confira a janela.".into());
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let result = unsafe {
            let result = QueryFullProcessImageNameW(
                info.hProcess,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            );
            let _ = CloseHandle(info.hProcess);
            result
        };
        result.map_err(|e| e.to_string())?;
        let actual = String::from_utf16_lossy(&buf[..len as usize]);
        let expected = std::env::current_exe().map_err(|e| e.to_string())?;
        if !actual.eq_ignore_ascii_case(&expected.to_string_lossy()) {
            return Err(format!(
                "O Windows iniciou {} em vez do NeXFiles.",
                std::path::Path::new(&actual)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            ));
        }
        Ok(())
    }
    pub fn apply(self, on: bool) -> io::Result<()> {
        let (root, _) = HKCU.create_subkey(r"Software\Classes")?;
        self.change(&root, on)?;
        unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSH, None, None) };
        if on && !self.active(&winreg::HKCR).unwrap_or(false) {
            self.change(&root, false)?;
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST | SHCNF_FLUSH, None, None) };
            return Err(io::Error::other(
                "O Windows não reconheceu os comandos. A alteração foi desfeita.",
            ));
        }
        Ok(())
    }
}
// Upgrade only a complete v0.5.5 registration owned by this executable.
pub fn upgrade() {
    let Ok(root) = HKCU.open_subkey(r"Software\Classes") else {
        return;
    };
    for action in [Action::Folders, Action::Shortcut] {
        if action.legacy(&root) && !action.enabled() {
            let _ = action.apply(true);
        }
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
    let class = format!("NeXFiles-Test-{}", crate::util::now_nanos());
    let path = format!(r"Software\Classes\{class}");
    let (root, _) = HKCU.create_subkey(&path).unwrap();
    let run = || -> io::Result<()> {
        for action in [Action::Folders, Action::Shortcut] {
            for (path, name, expected) in action.entries()?.into_iter().take(2) {
                root.create_subkey(path)?.0.set_value(name, &expected)?;
            }
            assert!(action.legacy(&root));
            if matches!(action, Action::Folders) {
                for (path, name, expected) in action.entries()?.into_iter().skip(2).take(4) {
                    root.create_subkey(path)?.0.set_value(name, &expected)?;
                }
                assert!(!action.active(&root).unwrap_or(false));
            }
            action.change(&root, true)?;
            assert!(action.active(&root)?);
            let merged = winreg::HKCR.open_subkey(&class)?;
            assert!(action.active(&merged)?);
            drop(merged);
            action.change(&root, false)?;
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

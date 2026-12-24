use std::path::Path;
use windows::{
    core::{Interface, BSTR},
    Win32::{
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider, CLSCTX_ALL,
                COINIT_APARTMENTTHREADED,
            },
            Variant::VARIANT,
        },
        UI::Shell::{
            IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellWindows,
            SID_STopLevelBrowser, ShellWindows, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH,
        },
    },
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

// Quote each argument for the browser's Windows argv parser. Explorer receives
// the application path separately and invokes it without a command interpreter.
fn parameters(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            let mut value = String::from("\"");
            let mut slashes = 0;
            for ch in arg.chars() {
                if ch == '\\' {
                    slashes += 1;
                } else {
                    if ch == '"' {
                        value.extend(std::iter::repeat_n('\\', slashes + 1));
                    }
                    value.extend(std::iter::repeat_n('\\', slashes));
                    value.push(ch);
                    slashes = 0;
                }
            }
            value.extend(std::iter::repeat_n('\\', slashes * 2));
            value.push('"');
            value
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn launch(path: &Path, args: &[String]) -> Result<(), String> {
    let target = path
        .to_str()
        .ok_or("Browser executable path is not Unicode")?;
    let args = parameters(args);
    if target.encode_utf16().count() + args.encode_utf16().count() > 30_000 {
        return Err("Too many URLs for a single Windows browser launch".into());
    }
    // Tezbar contains extension children in a kill-on-close job. Execute from the
    // desktop Explorer process so a newly started browser survives session exit.
    let open = || -> windows::core::Result<()> {
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
            let _apartment = Apartment;
            let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
            let mut hwnd = 0;
            let desktop = windows.FindWindowSW(
                &VARIANT::default(),
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            let service: IServiceProvider = desktop.cast()?;
            let browser: IShellBrowser = service.QueryService(&SID_STopLevelBrowser)?;
            let view = browser.QueryActiveShellView()?;
            let folder: IShellFolderViewDual = view.GetItemObject(SVGIO_BACKGROUND)?;
            let shell: IShellDispatch2 = folder.Application()?.cast()?;
            shell.ShellExecute(
                &BSTR::from(target),
                &VARIANT::from(BSTR::from(args)),
                &VARIANT::from(BSTR::from("")),
                &VARIANT::from(BSTR::from("open")),
                &VARIANT::from(1i32),
            )
        }
    };
    open().map_err(|error| format!("Windows Explorer could not start the browser: {error}"))
}

#[cfg(test)]
mod tests {
    use super::parameters;

    #[test]
    fn browser_parameters_keep_spaces_quotes_and_trailing_slashes_in_one_argument() {
        assert_eq!(
            parameters(&[
                "--profile-directory=Profile 2".into(),
                r#"C:\Sample Files\"#.into(),
                r#"a"b"#.into()
            ]),
            r#""--profile-directory=Profile 2" "C:\Sample Files\\" "a\"b""#
        );
    }
}

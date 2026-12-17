use std::thread;
use std::time::Duration;

fn main() {
    // Servidor axum en hilo separado
    let server_thread = thread::spawn(|| {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            if let Err(e) = g360_db_ventas::api::run().await {
                eprintln!("Error en API: {e}");
            }
        });
    });

    // Tray icon + message loop en hilo principal (Windows)
    run_tray_icon();

    let _ = server_thread.join();
}

fn run_tray_icon() {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use windows_sys::Win32::UI::Shell::*;
    use windows_sys::Win32::Foundation::*; use windows_sys::Win32::Foundation::{HWND, WPARAM, LPARAM, LRESULT};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    unsafe {
        let hinstance = GetModuleHandleW(std::ptr::null());
        let class_name: Vec<u16> = OsStr::new("G360ApiTray").encode_wide().chain(std::iter::once(0)).collect();
        let window_name: Vec<u16> = OsStr::new("G360 API").encode_wide().chain(std::iter::once(0)).collect();

        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: 0 as _,
            hCursor: 0 as _,
            hbrBackground: 0 as _,
            lpszMenuName: std::ptr::null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            window_name.as_ptr(),
            WS_OVERLAPPED,
            0, 0, 0, 0,
            0 as HWND,
            0 as _,
            hinstance,
            std::ptr::null(),
        );

        if hwnd == 0 as HWND {
            eprintln!("Failed to create window");
            return;
        }

        // Cargar icono
        let icon_handle = {
            let mut paths = vec![];
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    paths.push(dir.join("icon.ico"));
                }
            }
            paths.push(std::path::PathBuf::from("src-tauri/icons/icon.ico"));

            let mut loaded = 0 as HICON;
            for p in &paths {
                if p.exists() {
                    let path_w: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
                    let h = LoadImageW(0 as HINSTANCE, path_w.as_ptr(), 1, 32, 32, 0x00000010);
                    if h != 0 as HICON {
                        loaded = h as HICON;
                        eprintln!("Icono cargado desde: {}", p.display());
                        break;
                    }
                }
            }
            if loaded == 0 as HICON {
                eprintln!("Usando icono por defecto del sistema");
                LoadIconW(0 as HINSTANCE, IDI_APPLICATION)
            } else {
                loaded
            }
        };

        // Agregar tray icon
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP | NIF_MESSAGE,
            uCallbackMessage: WM_USER + 1,
            hIcon: icon_handle,
            szTip: [0; 128],
            dwState: 0,
            dwStateMask: 0,
            szInfo: [0; 256],
            Anonymous: std::mem::zeroed(),
            szInfoTitle: [0; 64],
            dwInfoFlags: 0,
            guidItem: std::mem::zeroed(),
            hBalloonIcon: 0 as _,
        };

        let tip = "G360 API - Activo (puerto 8080)";
        let tip_w: Vec<u16> = OsStr::new(tip).encode_wide().chain(std::iter::once(0)).collect();
        for (i, &ch) in tip_w.iter().enumerate() {
            if i < nid.szTip.len() { nid.szTip[i] = ch; }
        }

        let ok = Shell_NotifyIconW(NIM_ADD, &nid);
        eprintln!("Shell_NotifyIconW NIM_ADD: {}", ok);

        // Mostrar balloon notification
        nid.uFlags = NIF_INFO;
        let info = "API escuchando en http://localhost:8080";
        let info_w: Vec<u16> = OsStr::new(info).encode_wide().chain(std::iter::once(0)).collect();
        for (i, &ch) in info_w.iter().enumerate() {
            if i < nid.szInfo.len() { nid.szInfo[i] = ch; }
        }
        let title = "G360 API - Activo";
        let title_w: Vec<u16> = OsStr::new(title).encode_wide().chain(std::iter::once(0)).collect();
        for (i, &ch) in title_w.iter().enumerate() {
            if i < nid.szInfoTitle.len() { nid.szInfoTitle[i] = ch; }
        }
        nid.dwInfoFlags = 0x00000001; // NIIF_INFO
        Shell_NotifyIconW(NIM_MODIFY, &nid);
        eprintln!("Balloon notification enviada");

        // Message loop
        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, 0 as HWND, 0, 0);
            if ret == 0 || ret == -1 {
                eprintln!("Message loop ended: ret={}", ret);
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Cleanup
        Shell_NotifyIconW(NIM_DELETE, &nid);
        DestroyWindow(hwnd);
    }
}

use windows_sys::Win32::Foundation::{HWND, WPARAM, LPARAM, LRESULT}; unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    match msg {
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        WM_COMMAND => 0,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// Agrega o quita el API del inicio de Windows via registro.
fn toggle_autostart() {
    use std::process::Command;
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return,
    };
    let exe_str = exe.to_string_lossy().to_string();
    let check = Command::new("reg")
        .args(["query", "HKCU\\\\Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Run", "/v", "G360-API"])
        .output();
    let exists = check.map(|o| o.status.success()).unwrap_or(false);
    if exists {
        let _ = Command::new("reg")
            .args(["delete", "HKCU\\\\Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Run", "/v", "G360-API", "/f"])
            .output();
        eprintln!("Auto-start deshabilitado");
    } else {
        let _ = Command::new("reg")
            .args(["add", "HKCU\\\\Software\\\\Microsoft\\\\Windows\\\\CurrentVersion\\\\Run", "/v", "G360-API", "/t", "REG_SZ", "/d", &exe_str, "/f"])
            .output();
        eprintln!("Auto-start habilitado: {}", exe_str);
    }
}

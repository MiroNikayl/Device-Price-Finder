#[cfg(windows)]
mod imp {
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2EnvironmentOptions,
};
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{s, w, HRESULT, HSTRING, Interface, PCWSTR};
use windows::Win32::Foundation::{FreeLibrary, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow,
    TranslateMessage, CW_USEDEFAULT, MSG, SW_HIDE, SW_SHOW, WM_APP, WM_CLOSE, WM_SIZE, WNDCLASSW,
    WS_OVERLAPPEDWINDOW,
};

const WM_APP_SHOW: u32 = WM_APP + 1;
const WM_APP_HIDE: u32 = WM_APP + 2;
const WM_APP_SHUTDOWN: u32 = WM_APP + 3;

static RUNNING: AtomicBool = AtomicBool::new(false);
static HOST_HWND: AtomicIsize = AtomicIsize::new(0);
static VISIBLE: AtomicBool = AtomicBool::new(false);
static CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);
static INIT_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

thread_local! {
    static TLS_CTRL: std::cell::RefCell<Option<ICoreWebView2Controller>> =
        const { std::cell::RefCell::new(None) };
}

pub fn ensure_started() {
    let lock = INIT_LOCK.get_or_init(|| Mutex::new(()));
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if RUNNING.load(Ordering::SeqCst) {
        return;
    }
    RUNNING.store(true, Ordering::SeqCst);

    std::thread::spawn(|| unsafe {
        let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();

        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("DevicePriceFinderWV2Host");
        if !CLASS_REGISTERED.swap(true, Ordering::SeqCst) {
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);
        }

        let hwnd = CreateWindowExW(
            Default::default(),
            class_name,
            w!("Device Price Finder — Встроенный браузер (закройте, чтобы скрыть)"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1120,
            760,
            None,
            None,
            hinstance,
            None,
        )
        .unwrap_or_default();

        if hwnd.0.is_null() {
            if com_ok {
                CoUninitialize();
            }
            RUNNING.store(false, Ordering::SeqCst);
            return;
        }
        HOST_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let local_app = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
        let data_dir: PathBuf = PathBuf::from(local_app).join("device-price-finder-wv2");
        let _ = std::fs::create_dir_all(&data_dir);
        let data_hstr = HSTRING::from(data_dir.to_string_lossy().as_ref());

        static WV2_LOADER_BYTES: &[u8] = include_bytes!("../WebView2Loader.dll");
        let loader_path = data_dir.join("WebView2Loader.dll");
        let need_write = std::fs::read(&loader_path)
            .map(|b| b.as_slice() != WV2_LOADER_BYTES)
            .unwrap_or(true);
        if need_write {
            let _ = std::fs::write(&loader_path, WV2_LOADER_BYTES);
        }
        let loader_hstr = HSTRING::from(loader_path.to_string_lossy().as_ref());
        let loaded_mod = LoadLibraryW(&loader_hstr).ok();

        {
            let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |res, env: Option<ICoreWebView2Environment>| {
                    if let Err(e) = res {
                        eprintln!("[WV2] env_handler error: {e:?}");
                        let _ = PostMessageW(hwnd, WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                        return Ok(());
                    }
                    let Some(env) = env else {
                        let _ = PostMessageW(hwnd, WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                        return Ok(());
                    };

                    let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(
                        Box::new(move |cres, ctrl: Option<ICoreWebView2Controller>| {
                            if cres.is_err() {
                                let _ = PostMessageW(hwnd, WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                                return Ok(());
                            }
                            let Some(ctrl) = ctrl else {
                                let _ = PostMessageW(hwnd, WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                                return Ok(());
                            };
                            let mut rc = RECT::default();
                            let _ = GetClientRect(hwnd, &mut rc);
                            let _ = ctrl.SetBounds(rc);
                            let _ = ctrl.SetIsVisible(VISIBLE.load(Ordering::SeqCst));
                            TLS_CTRL.with(|c| *c.borrow_mut() = Some(ctrl));
                            Ok(())
                        }),
                    );
                    if env.CreateCoreWebView2Controller(hwnd, &ctrl_handler).is_err() {
                        let _ = PostMessageW(hwnd, WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
                    }
                    Ok(())
                },
            ));

            let opts = CoreWebView2EnvironmentOptions::default();
            opts.set_additional_browser_arguments(
                "--remote-debugging-port=9222 --remote-debugging-address=127.0.0.1 --disable-gpu --renderer-process-limit=1 --js-flags=--max-old-space-size=256 --disable-accelerated-2d-canvas --disable-site-isolation-trials --disk-cache-size=1 --media-cache-size=1 --mute-audio --disable-background-networking --no-pings --disable-features=Translate,BackForwardCache,MediaRouter,OptimizationHints".to_string(),
            );
            let env_opts: ICoreWebView2EnvironmentOptions = opts.into();

            let mut init_ok = false;
            if let Some(hmod) = loaded_mod {
                if let Some(proc_addr) =
                    GetProcAddress(hmod, s!("CreateCoreWebView2EnvironmentWithOptions"))
                {
                    type CreateEnvFn = unsafe extern "system" fn(
                        PCWSTR,
                        PCWSTR,
                        *mut core::ffi::c_void,
                        *mut core::ffi::c_void,
                    ) -> HRESULT;
                    let create_env: CreateEnvFn = std::mem::transmute(proc_addr);
                    let hr = create_env(
                        PCWSTR::null(),
                        PCWSTR::from_raw(data_hstr.as_ptr()),
                        env_opts.as_raw(),
                        env_handler.as_raw(),
                    );
                    if hr.is_err() {
                        eprintln!("[WV2] CreateCoreWebView2EnvironmentWithOptions hr: {hr:?}");
                    } else {
                        init_ok = true;
                    }
                }
            }

            if !init_ok {
                let _ = DestroyWindow(hwnd);
            } else {
                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            TLS_CTRL.with(|c| {
                if let Some(ctrl) = c.borrow_mut().take() {
                    let _ = ctrl.Close();
                }
            });
        }

        if let Some(hmod) = loaded_mod {
            let _ = FreeLibrary(hmod);
        }
        if com_ok {
            CoUninitialize();
        }
        HOST_HWND.store(0, Ordering::SeqCst);
        VISIBLE.store(false, Ordering::SeqCst);
        RUNNING.store(false, Ordering::SeqCst);
    });
}

pub fn show_window() {
    ensure_started();
    for _ in 0..20 {
        let raw = HOST_HWND.load(Ordering::SeqCst);
        if raw != 0 {
            unsafe {
                let _ = PostMessageW(HWND(raw as *mut _), WM_APP_SHOW, WPARAM(0), LPARAM(0));
            }
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

pub fn hide_window() {
    VISIBLE.store(false, Ordering::SeqCst);
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_APP_HIDE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn toggle_window() {
    if VISIBLE.load(Ordering::SeqCst) {
        hide_window();
    } else {
        show_window();
    }
}

/// Выгружает фоновые процессы WebView2 после завершения поиска, если окно проверок скрыто.
pub fn shutdown_if_hidden() {
    let lock = INIT_LOCK.get_or_init(|| Mutex::new(()));
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    if VISIBLE.load(Ordering::SeqCst) {
        return;
    }
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), WM_APP_SHUTDOWN, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn is_visible() -> bool {
    VISIBLE.load(Ordering::SeqCst)
}

pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            TLS_CTRL.with(|c| {
                if let Some(ctrl) = &*c.borrow() {
                    let _ = ctrl.SetIsVisible(false);
                }
            });
            VISIBLE.store(false, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_SIZE => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            TLS_CTRL.with(|c| {
                if let Some(ctrl) = &*c.borrow() {
                    let _ = ctrl.SetBounds(rc);
                }
            });
            LRESULT(0)
        }
        WM_APP_SHOW => {
            TLS_CTRL.with(|c| {
                if let Some(ctrl) = &*c.borrow() {
                    let _ = ctrl.SetIsVisible(true);
                }
            });
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            VISIBLE.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_APP_HIDE => {
            let _ = ShowWindow(hwnd, SW_HIDE);
            TLS_CTRL.with(|c| {
                if let Some(ctrl) = &*c.borrow() {
                    let _ = ctrl.SetIsVisible(false);
                }
            });
            VISIBLE.store(false, Ordering::SeqCst);
            LRESULT(0)
        }
        WM_APP_SHUTDOWN => {
            TLS_CTRL.with(|c| {
                if let Some(ctrl) = c.borrow_mut().take() {
                    let _ = ctrl.Close();
                }
            });
            let _ = DestroyWindow(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
}

#[cfg(not(windows))]
#[allow(dead_code)]
mod imp {
    pub fn ensure_started() {}
    pub fn show_window() {}
    pub fn hide_window() {}
    pub fn toggle_window() {}
    pub fn shutdown_if_hidden() {}
    pub fn is_visible() -> bool {
        false
    }
    pub fn is_running() -> bool {
        false
    }
}

pub use imp::*;

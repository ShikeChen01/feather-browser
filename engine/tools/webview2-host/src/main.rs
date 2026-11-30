//! `webview2-host --url <address> --data-dir <folder> [--size 1280x800]
//! [--position x,y] [--no-js] [--browser-args "..."] [--close-after-ms N]`
//!
//! Opens one top-level window whose client area is exactly the given size,
//! fills it with one WebView2, turns scripts off with `--no-js`
//! (`ICoreWebView2Settings::IsScriptEnabled`), navigates to the address, and
//! closes after the given time (or when the window is closed). Prints
//! `navigation completed <ok>` when the page has loaded. The user data
//! folder is the caller's: give it a new, empty folder and remove it after.

use std::sync::mpsc;
use std::time::Duration;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoreWebView2EnvironmentOptions, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, NavigationCompletedEventHandler,
};
use windows::Win32::Foundation::{E_POINTER, E_UNEXPECTED, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, w};

type Error = Box<dyn std::error::Error>;

extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_TIMER => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

struct Options {
    url: String,
    data_dir: String,
    width: i32,
    height: i32,
    position: Option<(i32, i32)>,
    scripts: bool,
    browser_args: String,
    close_after: Option<Duration>,
}

fn options() -> Result<Options, Error> {
    let mut options = Options {
        url: String::new(),
        data_dir: String::new(),
        width: 1280,
        height: 800,
        position: None,
        scripts: true,
        browser_args: String::new(),
        close_after: None,
    };
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match argument.as_str() {
            "--url" => options.url = value()?,
            "--data-dir" => options.data_dir = value()?,
            "--size" => {
                let size = value()?;
                let (w, h) = size.split_once('x').ok_or("--size WxH")?;
                (options.width, options.height) = (w.parse()?, h.parse()?);
            }
            "--position" => {
                let place = value()?;
                let (x, y) = place.split_once(',').ok_or("--position x,y")?;
                options.position = Some((x.trim().parse()?, y.trim().parse()?));
            }
            "--no-js" => options.scripts = false,
            "--browser-args" => options.browser_args = value()?,
            "--close-after-ms" => {
                options.close_after = Some(Duration::from_millis(value()?.parse()?));
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    if options.url.is_empty() || options.data_dir.is_empty() {
        return Err("--url and --data-dir are needed".into());
    }
    Ok(options)
}

fn main() -> Result<(), Error> {
    let options = options()?;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: w!("FeatherWebView2Host"),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            ..Default::default()
        };
        RegisterClassW(&class);
        let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: options.width,
            bottom: options.height,
        };
        AdjustWindowRect(&mut frame, style, false)?;
        let (x, y) = options.position.unwrap_or((CW_USEDEFAULT, CW_USEDEFAULT));
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("FeatherWebView2Host"),
            w!("WebView2 host"),
            style,
            x,
            y,
            frame.right - frame.left,
            frame.bottom - frame.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        // The environment, in the caller's data folder.
        let environment_options = CoreWebView2EnvironmentOptions::default();
        environment_options.set_additional_browser_arguments(options.browser_args.clone());
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(options.data_dir.as_str()),
            &ICoreWebView2EnvironmentOptions::from(environment_options),
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                move |error_code, environment| {
                    let result = error_code.and_then(|()| {
                        environment.ok_or_else(|| windows::core::Error::from(E_POINTER))
                    });
                    tx.send(result)
                        .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
                },
            )),
        )?;
        let environment: ICoreWebView2Environment = webview2_com::wait_with_pump(rx)??;

        // The controller: the WebView2 inside the window.
        let (tx, rx) = mpsc::channel();
        environment.CreateCoreWebView2Controller(
            hwnd,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |error_code, controller| {
                    let result = error_code.and_then(|()| {
                        controller.ok_or_else(|| windows::core::Error::from(E_POINTER))
                    });
                    tx.send(result)
                        .map_err(|_| windows::core::Error::from(E_UNEXPECTED))
                },
            )),
        )?;
        let controller: ICoreWebView2Controller = webview2_com::wait_with_pump(rx)??;
        let mut client = RECT::default();
        GetClientRect(hwnd, &mut client)?;
        controller.SetBounds(client)?;
        controller.SetIsVisible(true)?;

        let webview = controller.CoreWebView2()?;
        let settings = webview.Settings()?;
        settings.SetIsScriptEnabled(options.scripts)?;
        let mut token = 0i64;
        webview.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(|_, arguments| {
                let mut ok = BOOL::default();
                if let Some(arguments) = arguments {
                    let _ = arguments.IsSuccess(&mut ok);
                }
                println!("navigation completed {}", ok.as_bool());
                Ok(())
            })),
            &mut token,
        )?;
        webview.Navigate(&HSTRING::from(options.url.as_str()))?;

        if let Some(after) = options.close_after {
            SetTimer(Some(hwnd), 1, after.as_millis().min(u32::MAX as u128) as u32, None);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        let _ = controller.Close();
    }
    Ok(())
}

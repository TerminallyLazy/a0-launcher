use webview2_com::{Microsoft::Web::WebView2::Win32::ICoreWebView2Settings2, take_pwstr};
use windows_core::{HSTRING, Interface, PWSTR};
use wry::WebViewExtWindows;

pub(super) fn append_user_agent(view: &wry::WebView, version: &str) -> anyhow::Result<()> {
    // SAFETY: Called on the owning UI thread after creation and before navigation.
    let settings = unsafe { view.webview().Settings()? }.cast::<ICoreWebView2Settings2>()?;
    let mut raw = PWSTR::null();
    // SAFETY: WebView2 writes a task-allocated string to this out parameter.
    // take_pwstr copies it and frees it once with CoTaskMemFree.
    unsafe { settings.UserAgent(&mut raw)? };
    let current = take_pwstr(raw);
    if !current.contains("A0-Launcher/") {
        let agent = HSTRING::from(format!("{current} A0-Launcher/{version}").trim());
        // SAFETY: The UTF-16 buffer remains live for the synchronous setter.
        unsafe { settings.SetUserAgent(&agent)? };
    }
    Ok(())
}

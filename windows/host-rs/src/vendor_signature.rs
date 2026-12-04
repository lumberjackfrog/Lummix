use std::{mem, os::windows::ffi::OsStrExt, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{Cryptography::*, WinTrust::*},
};

struct Signer {
    thumbprint: String,
    name: String,
}

// The leaf must come from the chain that WinVerifyTrust actually accepted.
unsafe fn signer(state: HANDLE) -> Option<Signer> {
    if state.is_null() {
        return None;
    }
    let provider = WTHelperProvDataFromStateData(state).as_mut()?;
    let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0).as_mut()?;
    let cert = WTHelperGetProvCertFromChain(signer, 0)
        .as_ref()?
        .pCert
        .as_ref()?;
    let mut thumbprint = [0u8; 20];
    let mut bytes = thumbprint.len() as u32;
    if CertGetCertificateContextProperty(
        cert,
        CERT_SHA1_HASH_PROP_ID,
        thumbprint.as_mut_ptr().cast(),
        &mut bytes,
    ) == 0
        || bytes as usize != thumbprint.len()
    {
        return None;
    }
    let mut name = [0u16; 256];
    let count = CertGetNameStringW(
        cert,
        CERT_NAME_SIMPLE_DISPLAY_TYPE,
        0,
        ptr::null(),
        name.as_mut_ptr(),
        name.len() as u32,
    );
    if count < 2 || count as usize >= name.len() {
        return None;
    }
    Some(Signer {
        thumbprint: thumbprint
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect(),
        name: String::from_utf16(&name[..count as usize - 1]).ok()?,
    })
}

fn authenticate(path: &Path, cached_only: bool) -> Result<Signer, String> {
    let wide = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut file: WINTRUST_FILE_INFO = unsafe { mem::zeroed() };
    file.cbStruct = mem::size_of_val(&file) as u32;
    file.pcwszFilePath = wide.as_ptr();
    let mut data: WINTRUST_DATA = unsafe { mem::zeroed() };
    data.cbStruct = mem::size_of_val(&data) as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut file;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    data.fdwRevocationChecks = WTD_REVOKE_WHOLECHAIN;
    data.dwProvFlags = WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT;
    if cached_only { data.dwProvFlags |= WTD_CACHE_ONLY_URL_RETRIEVAL; }
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let status =
        unsafe { WinVerifyTrust(ptr::null_mut(), &mut action, ptr::addr_of_mut!(data).cast()) };
    let accepted = if status == 0 {
        unsafe { signer(data.hWVTStateData) }
    } else {
        None
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe { WinVerifyTrust(ptr::null_mut(), &mut action, ptr::addr_of_mut!(data).cast()) };
    accepted.ok_or_else(|| {
        format!(
            "Windows could not authenticate {} (0x{:08X})",
            path.file_name().unwrap_or_default().to_string_lossy(),
            status as u32
        )
    })
}

pub(crate) fn verify(folder: &Path) -> Result<serde_json::Value, String> {
    let setup = authenticate(&folder.join("VBCABLE_Setup_x64.exe"), false)?;
    let catalog = authenticate(&folder.join("vbaudio_cable64_win10.cat"), false)?;
    let evidence = serde_json::json!({
        "installerStatus":"Valid", "installerThumbprint":setup.thumbprint,
        "catalogStatus":"Valid", "catalogSigner":catalog.name,
    });
    if !crate::cable_setup::trusted_signatures(&evidence) {
        return Err(
            "The VB-Audio installer or Microsoft driver catalog has an unexpected signer.".into(),
        );
    }
    Ok(evidence)
}

pub(crate) fn microsoft_browser(path: &Path) -> bool {
    authenticate(path, true).is_ok_and(|signer| signer.name == "Microsoft Corporation")
}

#[cfg(test)]
mod browser_tests {
    #[test]
    #[ignore = "requires the installed WebView2 runtime executable"]
    fn installed_webview_accepts_offline_publisher_validation() {
        let path = std::env::var_os("LUMMIX_TEST_WEBVIEW_IMAGE").expect("installed WebView2 executable");
        assert!(super::microsoft_browser(std::path::Path::new(&path)));
    }
}

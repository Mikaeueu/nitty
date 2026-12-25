//! Acesso à biblioteca NSS, a mesma com que o Firefox protege a chave das
//! senhas salvas. Carregada só durante a importação.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_uint, c_ulong, c_void},
    path::Path,
    ptr::null_mut,
};
use zeroize::Zeroizing;

#[repr(C)]
struct SecItem {
    kind: c_uint,
    data: *mut u8,
    len: c_uint,
}

/// CK_GCM_PARAMS do PKCS#11 3.0.
#[repr(C)]
struct GcmParams {
    iv: *const u8,
    iv_len: c_ulong,
    iv_bits: c_ulong,
    aad: *const u8,
    aad_len: c_ulong,
    tag_bits: c_ulong,
}

const CKM_AES_GCM: c_ulong = 0x1087;

pub struct Nss {
    lib: *mut c_void,
    slot: *mut c_void,
}

/// Busca uma função da biblioteca com a assinatura pedida.
macro_rules! nss {
    ($self:expr, $name:literal, fn($($arg:ty),* $(,)?) -> $ret:ty) => {{
        let name: &CStr = $name;
        let symbol = unsafe { libc::dlsym($self.lib, name.as_ptr()) };
        if symbol.is_null() {
            return Err(format!("libnss3 sem {name:?}"));
        }
        // SAFETY: assinatura conforme os cabeçalhos públicos da NSS.
        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) -> $ret>(symbol) }
    }};
}

impl Nss {
    pub fn open(profile: &Path) -> Result<Self, String> {
        let lib = unsafe { libc::dlopen(c"libnss3.so".as_ptr(), libc::RTLD_NOW) };
        if lib.is_null() {
            return Err("biblioteca NSS não encontrada (pacote nss)".into());
        }
        let mut this = Self {
            lib,
            slot: null_mut(),
        };
        let dir = CString::new(format!("sql:{}", profile.display())).map_err(|e| e.to_string())?;
        let init = nss!(this, c"NSS_Init", fn(*const c_char) -> c_int);
        if unsafe { init(dir.as_ptr()) } != 0 {
            return Err("não foi possível abrir a chave do Firefox".into());
        }
        let slot = nss!(this, c"PK11_GetInternalKeySlot", fn() -> *mut c_void);
        this.slot = unsafe { slot() };
        if this.slot.is_null() {
            return Err("a NSS não abriu o cofre do Firefox".into());
        }
        Ok(this)
    }

    /// Senha principal do Firefox; vazia para quem não usa uma.
    pub fn login(&self, password: &str) -> Result<bool, String> {
        let check = nss!(
            self,
            c"PK11_CheckUserPassword",
            fn(*mut c_void, *const c_char) -> c_int
        );
        let password = Zeroizing::new(CString::new(password).map_err(|e| e.to_string())?);
        Ok(unsafe { check(self.slot, password.as_ptr()) } == 0)
    }

    /// Decifra AES-256-GCM (dados seguidos da marca) com a chave guardada sob
    /// este rótulo. A chave não é exportável: fica sempre dentro da NSS.
    pub fn decrypt(
        &self,
        label: &CStr,
        iv: &[u8; 12],
        aad: &[u8],
        msg: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, String> {
        let list = nss!(
            self,
            c"PK11_ListFixedKeysInSlot",
            fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void
        );
        let decrypt = nss!(
            self,
            c"PK11_Decrypt",
            fn(
                *mut c_void,
                c_ulong,
                *mut SecItem,
                *mut u8,
                *mut c_uint,
                c_uint,
                *const u8,
                c_uint,
            ) -> c_int
        );
        let free = nss!(self, c"PK11_FreeSymKey", fn(*mut c_void) -> ());
        let mut params = GcmParams {
            iv: iv.as_ptr(),
            iv_len: 12,
            iv_bits: 96,
            aad: aad.as_ptr(),
            aad_len: aad.len() as c_ulong,
            tag_bits: 128,
        };
        let mut item = SecItem {
            kind: 0,
            data: (&raw mut params).cast(),
            len: size_of::<GcmParams>() as c_uint,
        };
        let mut out = Zeroizing::new(vec![0; msg.len()]);
        let mut len = 0;
        let size = c_uint::try_from(msg.len()).map_err(|e| e.to_string())?;
        // SAFETY: os ponteiros valem durante a chamada e `size` é o tamanho
        // real de `out` e de `msg`.
        let status = unsafe {
            let key = list(self.slot, label.as_ptr(), null_mut());
            if key.is_null() {
                return Err("o Firefox não tem a chave das senhas".into());
            }
            let status = decrypt(
                key,
                CKM_AES_GCM,
                &mut item,
                out.as_mut_ptr(),
                &mut len,
                size,
                msg.as_ptr(),
                size,
            );
            free(key);
            status
        };
        if status != 0 {
            return Err("uma senha do Firefox não pôde ser decifrada".into());
        }
        out.truncate(len as usize);
        Ok(out)
    }
}

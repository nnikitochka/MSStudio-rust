//! Security metadata для Windows: чтение через открытый handle и приватный каталог журнала.

use std::ffi::{OsStr, c_void};
use std::fs::File;
use std::io;
use std::mem::size_of;
use std::os::windows::{
    ffi::OsStrExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::ptr;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACL, ATTRIBUTE_SECURITY_INFORMATION, DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION,
    GetAce, GetLengthSid, GetSecurityDescriptorControl, GetTokenInformation, IsValidAcl,
    IsValidSid, LABEL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, SCOPE_SECURITY_INFORMATION,
    TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER, TokenOwner, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::project_files::safe_open::windows::PinnedDir;

// PROCESS_TRUST_LABEL_SECURITY_INFORMATION (winnt.h). Не запрашиваем
// audit-only SACL: ACCESS_SYSTEM_SECURITY требует специальной привилегии.
const TRUST_LABEL_SECURITY_INFORMATION: u32 = 0x80;
const SYSTEM_SID: &[u8] = &[1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];

fn invalid() -> io::Error {
    io::Error::from(io::ErrorKind::InvalidData)
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: память выделена Windows для соответствующего API.
            unsafe { LocalFree(self.0) };
        }
    }
}

fn sid_bytes(sid: *mut c_void) -> io::Result<Vec<u8>> {
    if sid.is_null() || unsafe { IsValidSid(sid) } == 0 {
        return Err(invalid());
    }
    // SAFETY: SID получен от Windows и проверен, буфер жив до возврата.
    let size = unsafe { GetLengthSid(sid) } as usize;
    if !(8..=68).contains(&size) {
        return Err(invalid());
    }
    Ok(unsafe { std::slice::from_raw_parts(sid.cast::<u8>(), size) }.to_vec())
}

#[derive(Debug, Eq, PartialEq)]
struct Acl {
    revision: u8,
    aces: Vec<Vec<u8>>,
}
fn acl_value(acl: *mut ACL) -> io::Result<Option<Acl>> {
    if acl.is_null() {
        return Ok(None);
    }
    // SAFETY: ACL принадлежит security descriptor, проверяем перед чтением.
    if unsafe { IsValidAcl(acl) } == 0 {
        return Err(invalid());
    }
    let header = unsafe { *acl };
    let mut aces = Vec::with_capacity(header.AceCount as usize);
    for index in 0..header.AceCount as u32 {
        let mut ace = ptr::null_mut();
        if unsafe { GetAce(acl, index, &mut ace) } == 0 || ace.is_null() {
            return Err(invalid());
        }
        let ace = ace.cast::<windows_sys::Win32::Security::ACE_HEADER>();
        let length = unsafe { (*ace).AceSize } as usize;
        if length < size_of::<windows_sys::Win32::Security::ACE_HEADER>()
            || length > header.AclSize as usize
        {
            return Err(invalid());
        }
        aces.push(unsafe { std::slice::from_raw_parts(ace.cast::<u8>(), length) }.to_vec());
    }
    Ok(Some(Acl {
        revision: header.AclRevision,
        aces,
    }))
}

#[derive(Debug, Eq, PartialEq)]
pub(in crate::projects) struct SecuritySnapshot {
    owner: Vec<u8>,
    group: Vec<u8>,
    dacl: Option<Acl>,
    supplemental: Option<Acl>,
    control: u16,
}
impl SecuritySnapshot {
    pub(in crate::projects) fn read(file: &File) -> io::Result<Self> {
        let mut owner = ptr::null_mut();
        let mut group = ptr::null_mut();
        let mut dacl = ptr::null_mut();
        let mut sacl = ptr::null_mut();
        let mut descriptor = LocalAllocation(ptr::null_mut());
        // SAFETY: валидный HANDLE; Windows выделяет единый descriptor, освобождаемый LocalFree.
        let result = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION
                    | GROUP_SECURITY_INFORMATION
                    | DACL_SECURITY_INFORMATION
                    | LABEL_SECURITY_INFORMATION
                    | ATTRIBUTE_SECURITY_INFORMATION
                    | SCOPE_SECURITY_INFORMATION
                    | TRUST_LABEL_SECURITY_INFORMATION,
                &mut owner,
                &mut group,
                &mut dacl,
                &mut sacl,
                &mut descriptor.0,
            )
        };
        if result != 0 {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        let mut control = 0u16;
        let mut revision = 0u32;
        if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            owner: sid_bytes(owner)?,
            group: sid_bytes(group)?,
            dacl: acl_value(dacl)?,
            supplemental: acl_value(sacl)?,
            // Preserve explicit/protected/inherited ACL state as well as ACEs.
            control: control & 0x3f3c,
        })
    }
}

pub(in crate::projects) struct PrivateOwner {
    user: Vec<u8>,
    default_owner: Vec<u8>,
    sid_string: String,
}
impl PrivateOwner {
    pub(in crate::projects) fn current() -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: pseudo process HANDLE; token owned after success.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let user_info = token_info(&token, TokenUser)?;
        let owner_info = token_info(&token, TokenOwner)?;
        let user_sid = unsafe { (*user_info.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        let owner_sid = unsafe { (*owner_info.as_ptr().cast::<TOKEN_OWNER>()).Owner };
        let user = sid_bytes(user_sid)?;
        let default_owner = sid_bytes(owner_sid)?;
        let mut wide = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user_sid, &mut wide) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let string_guard = LocalAllocation(wide.cast());
        let mut length = 0;
        while length < 256 && unsafe { *wide.add(length) } != 0 {
            length += 1;
        }
        if length == 256 {
            return Err(invalid());
        }
        let sid_string = String::from_utf16(unsafe { std::slice::from_raw_parts(wide, length) })
            .map_err(|_| invalid())?;
        drop(string_guard);
        Ok(Self {
            user,
            default_owner,
            sid_string,
        })
    }

    pub(in crate::projects) fn check(&self, file: &File) -> io::Result<()> {
        let snapshot = SecuritySnapshot::read(file)?;
        // Default owner of an elevated token may be Administrators; a privileged
        // administrator can already access the process and its files.
        if snapshot.owner != self.user && snapshot.owner != self.default_owner {
            return Err(invalid());
        }
        let acl = snapshot.dacl.ok_or_else(invalid)?;
        // No NULL / permissive / unknown ACE. Only current user and LocalSystem.
        // ACE_HEADER + access mask occupy 8 bytes; the remainder is the SID.
        let mut user_allowed = false;
        for ace in acl.aces {
            if ace.len() < 12 || ace[0] != 0 {
                return Err(invalid());
            }
            let sid = &ace[8..];
            if sid == self.user.as_slice() {
                user_allowed = true;
            } else if sid != SYSTEM_SID {
                return Err(invalid());
            }
        }
        if !user_allowed {
            return Err(invalid());
        }
        Ok(())
    }

    pub(in crate::projects) fn create_directory(
        &self,
        parent: &PinnedDir,
        name: &OsStr,
    ) -> io::Result<PinnedDir> {
        // Explicit protected owner-only DACL at creation, not after writing a
        // draft. OI/CI applies it to future files and child directories.
        let descriptor_text = format!(
            "O:{}D:P(A;OICI;FA;;;{})(A;OICI;FA;;;SY)",
            self.sid_string, self.sid_string
        );
        let wide: Vec<u16> = OsStr::new(&descriptor_text)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut descriptor = LocalAllocation(ptr::null_mut());
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                1,
                &mut descriptor.0,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the parsed descriptor lives for the native relative creation.
        unsafe { parent.create_child_with_security(name, descriptor.0.cast()) }
    }
}

fn token_info(token: &OwnedHandle, class: i32) -> io::Result<Vec<usize>> {
    let mut size = 0u32;
    unsafe { GetTokenInformation(token.as_raw_handle(), class, ptr::null_mut(), 0, &mut size) };
    if size == 0 || size > 65536 {
        return Err(invalid());
    }
    let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            class,
            buffer.as_mut_ptr().cast(),
            size,
            &mut size,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

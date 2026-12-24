use regex::Regex;
use serde_json::Value;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const OPEN_MODE: u32 = 0o600;
const OPEN_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;

pub(crate) fn permit_path(base: Option<&Path>, terminal: &Value) -> Option<PathBuf> {
    let address = terminal["address"].as_str()?.rsplit('/').next()?;
    let id = address.strip_prefix('t')?;
    let created = terminal["created_ms"].as_u64()?;
    if id.is_empty()
        || id.len() > 32
        || !id.bytes().all(|b| b.is_ascii_alphanumeric())
        || created == 0
    {
        return None;
    }
    Some(base?.join(format!("{address}-{created}.preview")))
}

pub(crate) fn permitted(path: Option<&Path>) -> bool {
    path.and_then(|p| p.symlink_metadata().ok())
        .filter(|m| m.is_file() && m.len() == 0 && m.uid() == uid() && m.mode() & 0o022 == 0)
        .and_then(|m| m.modified().ok()?.elapsed().ok())
        .is_some_and(|age| age < Duration::from_secs(900))
}

pub(crate) struct Until {
    file: File,
    open: PathBuf,
    tab: PathBuf,
    resume: PathBuf,
    id: [u8; 32],
    parked: bool,
}

impl Until {
    pub(crate) fn claim(permit: &Path, want: Option<(&str, u32, u32)>) -> Option<Self> {
        let dir = permit.parent()?;
        host_dir(dir)?;
        let open = appended(permit, b".open");
        let resume = appended(permit, b".resume");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(OPEN_MODE)
            .custom_flags(OPEN_FLAGS)
            .open(&open)
            .ok()?;
        owned_open(&file, &open)?;
        file.try_lock().ok()?;
        let meta = owned_open(&file, &open)?;
        let parked = take_resume(&resume);
        let existing = (meta.len() == 32).then(|| read_id(&mut file)).flatten();
        let now = unix_secs();
        let keep = match (parked, want, existing, now) {
            (Some(p), Some((agent, term, fg)), Some(id), Some(now))
                if p.matches(&id, agent, term, fg, now) && private_tab(&tab_path(permit, &id)) =>
            {
                Some(id)
            }
            _ => None,
        };
        if let Some(prior) = existing {
            if keep != Some(prior) {
                let _ = fs::remove_file(tab_path(permit, &prior));
            }
        }
        let id = if let Some(id) = keep {
            id
        } else {
            let id = fresh_id()?;
            file.set_len(0).ok()?;
            file.seek(SeekFrom::Start(0)).ok()?;
            file.write_all(&id).ok()?;
            id
        };
        Some(Self {
            file,
            open,
            tab: tab_path(permit, &id),
            resume,
            id,
            parked: false,
        })
    }

    pub(crate) fn granted(&self) -> bool {
        private_tab(&self.tab)
    }

    pub(crate) fn park(&mut self, agent: &str, terminal: u32, foreground: u32) {
        if self.parked || !self.granted() || !self.ours() {
            return;
        }
        let Some(now) = unix_secs() else {
            return;
        };
        let Ok(id) = std::str::from_utf8(&self.id) else {
            return;
        };
        let line = format!(
            "{id} {agent} {terminal} {foreground} {}\n",
            now.saturating_add(120)
        );
        let Ok(mut file) = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(OPEN_MODE)
            .custom_flags(OPEN_FLAGS)
            .open(&self.resume)
        else {
            return;
        };
        if file.write_all(line.as_bytes()).is_err() || owned_open(&file, &self.resume).is_none() {
            let _ = fs::remove_file(&self.resume);
            return;
        }
        self.parked = true;
    }

    fn ours(&mut self) -> bool {
        owned_open(&self.file, &self.open).is_some_and(|m| m.len() == 32) && {
            let mut buf = [0u8; 32];
            self.file.seek(SeekFrom::Start(0)).is_ok()
                && self.file.read_exact(&mut buf).is_ok()
                && buf == self.id
        }
    }
}

impl Drop for Until {
    fn drop(&mut self) {
        if self.parked {
            return;
        }
        let _ = fs::remove_file(&self.tab);
        if self.ours() {
            let _ = fs::remove_file(&self.open);
        }
    }
}

fn uid() -> u32 {
    unsafe { libc::geteuid() }
}

fn appended(path: &Path, suffix: &[u8]) -> PathBuf {
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    bytes.extend_from_slice(suffix);
    PathBuf::from(OsStr::from_bytes(&bytes))
}

fn tab_path(permit: &Path, id: &[u8; 32]) -> PathBuf {
    let mut suffix = [0u8; 37];
    suffix[0] = b'.';
    suffix[1..33].copy_from_slice(id);
    suffix[33..].copy_from_slice(b".tab");
    appended(permit, &suffix)
}

fn private_tab(path: &Path) -> bool {
    path.symlink_metadata()
        .ok()
        .is_some_and(|m| m.is_file() && m.len() == 0 && m.uid() == uid() && m.mode() & 0o022 == 0)
}

fn read_id(file: &mut File) -> Option<[u8; 32]> {
    let mut buf = [0u8; 32];
    file.seek(SeekFrom::Start(0)).ok()?;
    file.read_exact(&mut buf).ok()?;
    buf.iter()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        .then_some(buf)
}

struct Resume {
    id: [u8; 32],
    agent: String,
    terminal: u32,
    foreground: u32,
    expire: u64,
}

impl Resume {
    fn matches(
        &self,
        id: &[u8; 32],
        agent: &str,
        terminal: u32,
        foreground: u32,
        now: u64,
    ) -> bool {
        &self.id == id
            && self.agent == agent
            && self.terminal == terminal
            && self.foreground == foreground
            && self.expire > now
            && self.expire <= now.saturating_add(120)
    }
}

fn take_resume(path: &Path) -> Option<Resume> {
    let parsed = read_resume(path);
    fs::remove_file(path).ok()?;
    parsed
}

fn read_resume(path: &Path) -> Option<Resume> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open(path)
        .ok()?;
    let meta = owned_open(&file, path)?;
    let len = usize::try_from(meta.len()).ok()?;
    if len == 0 || len > 256 {
        return None;
    }
    let mut buf = [0u8; 256];
    file.read_exact(&mut buf[..len]).ok()?;
    parse_resume(&buf[..len])
}

fn parse_resume(bytes: &[u8]) -> Option<Resume> {
    let line = std::str::from_utf8(bytes).ok()?.trim_end_matches('\n');
    if line.contains('\n') {
        return None;
    }
    let mut parts = line.split(' ');
    let id = parts.next()?;
    let agent = parts.next()?;
    let terminal = parts.next()?.parse().ok()?;
    let foreground = parts.next()?.parse().ok()?;
    let expire = parts.next()?.parse().ok()?;
    if parts.next().is_some()
        || id.len() != 32
        || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        || agent.is_empty()
        || agent.len() > 16
        || !agent.bytes().all(|b| b.is_ascii_lowercase())
    {
        return None;
    }
    let mut id_bytes = [0u8; 32];
    id_bytes.copy_from_slice(id.as_bytes());
    Some(Resume {
        id: id_bytes,
        agent: agent.to_string(),
        terminal,
        foreground,
        expire,
    })
}

fn unix_secs() -> Option<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn host_dir(dir: &Path) -> Option<()> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .ok()?;
            fs::symlink_metadata(dir).ok()?
        }
        Err(_) => return None,
    };
    (meta.file_type().is_dir() && meta.uid() == uid()).then_some(())
}

fn owned_open(file: &File, path: &Path) -> Option<fs::Metadata> {
    let fd = file.metadata().ok()?;
    let path = fs::symlink_metadata(path).ok()?;
    (private_open(&fd) && private_open(&path) && fd.dev() == path.dev() && fd.ino() == path.ino())
        .then_some(fd)
}

fn private_open(m: &fs::Metadata) -> bool {
    m.is_file() && m.nlink() == 1 && m.uid() == uid() && m.mode() & 0o7777 == OPEN_MODE
}

fn fresh_id() -> Option<[u8; 32]> {
    let mut raw = [0u8; 16];
    OpenOptions::new()
        .read(true)
        .custom_flags(OPEN_FLAGS)
        .open("/dev/urandom")
        .ok()?
        .read_exact(&mut raw)
        .ok()?;
    let mut id = [0u8; 32];
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in raw.iter().enumerate() {
        id[i * 2] = HEX[(b >> 4) as usize];
        id[i * 2 + 1] = HEX[(b & 0xf) as usize];
    }
    Some(id)
}

pub(crate) fn sensitive(line: &str) -> bool {
    static WORD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?i)(?:^|[^a-z0-9])(?:pass\s*(?:word|phrase|code|key)|pin|otp|totp|2fa|mfa|token|api[ _-]*key|",
        r"(?:access|secret|private)[ _-]*key|secret|one[ -]*time(?:[ -]*code)?|",
        r"(?:verification|authentication|security|recovery|backup|login|device|confirmation)[ -]*code|",
        r"mot\s*de\s*passe|passwort|kennwort|contrase[ñn]\u{0303}?a|senha|m[aậ](?:\u{0323}\u{0302})?t\s*kh[aẩ](?:\u{0302}\u{0309})?u|",
        r"code\s*(?:de\s*)?(?:v[eé]rification|validation|confirmation)|",
        r"(?:best[äa]tigungs|verifizierungs|sicherheits)[ -]?code|einmal[ -]?(?:code|passwort)|",
        r"c[oó]digo\s*(?:de\s*)?(?:verificaci[oó]n|confirmaci[oó]n|verifica[cç][aã]o|confirma[cç][aã]o)|",
        r"m[ãa]\s*x[áa]c\s*(?:minh|th[ựu]c)|jeton|cl[eé]\s*api|clave\s*api|chave\s*api|",
        r"api[\s-]*schl[uü]ssel|kh[oó]a\s*api)|",
        r"비밀\s*번호|패스키|패스워드|암호|토큰|핀\s*번호|(?:인증|보안|일회용)\s*(?:번호|코드|문자)|",
        r"(?:API|비밀|개인)\s*키|",
        r"パスワード|パス(?:キー|フレーズ|コード)|暗証\s*番号|トークン|ワンタイム(?:\s*(?:パスワード|コード))?|",
        r"(?:認証|確認|検証|セキュリティ)\s*コード|(?:API|秘密)\s*(?:キー|鍵)|",
        r"密[码碼]|口令|令牌|(?:验证|驗證|确认|確認|认证|認證|校验|校驗|安全|动态|動態)\s*[码碼]|",
        r"(?:API\s*)?(?:密钥|金鑰)|私[钥鑰]|",
        r"пароль(?:\s*(?:пользователя|користувача))?|токен|",
        r"код\s*(?:подтверждения|проверки|підтвердження|перевірки)|",
        r"(?:API|секретн(?:ый|ий))\s*ключ|ключ\s*API|",
        r"κωδικός\s*(?:πρόσβασης|επαλήθευσης|επιβεβαίωσης)|διακριτικό|κλειδί\s*API|",
        r"รหัสผ่าน|รหัสยืนยัน|โทเค็น|คีย์\s*API"
    )).unwrap()
    });
    static REQUEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?:enter|type|paste|provide|input|confirm|verify)\b|输入|輸入|",
            r"\b(?:entr(?:er|ez)|sais(?:ir|issez)|tap(?:er|ez)|eingeben|ingrese|introduzca|digite|insira)\b|",
            r"введите|введіть|εισάγετε|\bnhập\b|กรอก|ป้อน"
        ))
        .unwrap()
    });
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:[›❯>]\s*)?(?:(?:access|secret|personal access|auth|security|login|user|your)[ _-]*)?$",
        )
        .unwrap()
    });
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^([:：=]|(?:을|를)?\s*입력|(?:を|に)?\s*入力|输入|輸入|for\b.*[:：]|ein(?:geben)?\b)",
        )
        .unwrap()
    });
    let line = line.trim();
    WORD.find_iter(line).any(|m| {
        let before = &line[..m.start()];
        let after = &line[m.end()..];
        !after.starts_with(|c: char| c.is_ascii_alphanumeric())
            && (SUFFIX.is_match(after.trim_start())
                || REQUEST.is_match(before)
                || (after.is_empty() && PREFIX.is_match(before.trim())))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct TempDir(PathBuf);

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn permitted_rejects_writable_grant_and_accepts_private_file() {
        let dir = TempDir(std::env::temp_dir().join(format!(
            "sshift-permitted-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )));
        fs::create_dir(&dir.0).unwrap();
        let path = dir.0.join("t2-123.preview");
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(permitted(Some(&path)), "private fresh grant rejected");
        for mode in [0o620, 0o602, 0o666] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert!(
                !permitted(Some(&path)),
                "writable grant mode {mode:o} accepted"
            );
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(permitted(Some(&path)), "private grant rejected after reset");
    }

    #[test]
    fn sensitive_blocks_japanese_and_chinese_prompts() {
        for line in [
            "密码:",
            "密碼:",
            "パスワード:",
            "密码",
            "密碼",
            "パスワード",
            "请输入密码",
            "請輸入密碼",
            "パスワードを入力してください",
            "› 密碼",
            "令牌:",
            "トークン:",
            "验证码:",
            "驗證碼:",
            "認証コード:",
            "API密钥:",
            "API金鑰:",
            "APIキー:",
        ] {
            assert!(sensitive(line), "{line}");
        }
    }

    #[test]
    fn sensitive_allows_normal_cjk_text() {
        for line in [
            "今日はいい天気です",
            "请帮我写一个排序函数",
            "請幫我寫一個排序函式",
            "密码学入门",
            "トークンを更新する関数",
            "讨论令牌刷新逻辑",
        ] {
            assert!(!sensitive(line), "{line}");
        }
    }

    #[test]
    fn sensitive_blocks_localized_credential_prompts() {
        for line in [
            "Mot de passe :",
            "Passwort:",
            "Contraseña:",
            "Senha:",
            "Пароль:",
            "Пароль користувача:",
            "Κωδικός πρόσβασης:",
            "Mật khẩu:",
            "รหัสผ่าน:",
            "› Senha",
            "Entrez le mot de passe",
            "Passwort eingeben",
            "Geben Sie das Passwort ein",
            "Contrasen\u{303}a:",
            "Ma\u{323}\u{302}t kha\u{302}\u{309}u:",
            "Введіть пароль",
            "Nhập mật khẩu",
            "กรอกรหัสผ่าน",
            "code de vérification:",
            "Bestätigungscode:",
            "código de verificación:",
            "код подтверждения:",
            "mã xác minh:",
            "รหัสยืนยัน:",
            "jeton:",
            "clé API:",
            "API-Schlüssel:",
            "токен:",
            "คีย์ API:",
        ] {
            assert!(sensitive(line), "{line}");
        }
    }

    #[test]
    fn sensitive_allows_localized_discussion() {
        for line in [
            "contraseña segura",
            "un mot de passe faible",
            "Passwort manager",
            "usar senha forte",
            "обновить пароль позже",
            "κωδικός στην τεκμηρίωση",
            "mật khẩu mạnh",
            "ใช้รหัสผ่านที่แข็งแรง",
        ] {
            assert!(!sensitive(line), "{line}");
        }
    }
}

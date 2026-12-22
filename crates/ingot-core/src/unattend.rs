use crate::Error;
use crate::regional;

pub use crate::regional::{RegionalSettings, regional_from_this_user};

pub use crate::iso::WinArch;

impl WinArch {
    pub fn processor_architecture(self) -> &'static str {
        match self {
            WinArch::X64 => "amd64",
            WinArch::Arm64 => "arm64",
            WinArch::X86 => "x86",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WindowsSetupOptions {
    pub bypass_hardware_checks: bool,
    pub allow_local_account: bool,
    pub local_account: Option<String>,
    pub regional: Option<RegionalSettings>,
    pub skip_privacy_questions: bool,
    pub disable_device_encryption: bool,
}

impl WindowsSetupOptions {
    pub fn any(&self) -> bool {
        self.bypass_hardware_checks
            || self.allow_local_account
            || self.local_account.is_some()
            || self.regional.is_some()
            || self.skip_privacy_questions
            || self.disable_device_encryption
    }
}

pub const UNATTEND_NAMESPACE: &str = "urn:schemas-microsoft-com:unattend";
pub const WCM_NAMESPACE: &str = "http://schemas.microsoft.com/WMIConfig/2002/State";
pub const PUBLIC_KEY_TOKEN: &str = "31bf3856ad364e35";
pub const MAX_LOCAL_ACCOUNT_NAME: usize = 20;
pub const LOCAL_ACCOUNT_GROUP: &str = "Administrators";

pub const LAB_CONFIG_COMMANDS: [(&str, &str); 3] = [
    (
        "reg.exe add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassTPMCheck /t REG_DWORD /d 1 /f",
        "Skip the TPM 2.0 requirement check",
    ),
    (
        "reg.exe add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassSecureBootCheck /t REG_DWORD /d 1 /f",
        "Skip the Secure Boot requirement check",
    ),
    (
        "reg.exe add HKLM\\SYSTEM\\Setup\\LabConfig /v BypassRAMCheck /t REG_DWORD /d 1 /f",
        "Skip the 4 GB memory requirement check",
    ),
];

pub const BYPASS_NRO_COMMAND: (&str, &str) = (
    "reg.exe add HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\OOBE /v BypassNRO /t REG_DWORD /d 1 /f",
    "Offer setup without an internet connection",
);

pub const PREVENT_DEVICE_ENCRYPTION_COMMAND: (&str, &str) = (
    "reg.exe add HKLM\\SYSTEM\\CurrentControlSet\\Control\\BitLocker /v PreventDeviceEncryption /t REG_DWORD /d 1 /f",
    "Turn off automatic device encryption",
);

pub const PASSWORD_AGE_COMMAND: (&str, &str) =
    ("net.exe accounts /maxpwage:unlimited", "Passwords of local accounts do not expire");

pub fn password_change_command(name: &str) -> String {
    format!("net.exe user \"{name}\" /logonpasswordchg:yes")
}

const WINDOWS_FORBIDDEN: &[char] =
    &['/', '\\', '[', ']', ':', '|', '<', '>', '+', '=', ';', ',', '?', '*', '%', '@', '"'];
const COMMAND_UNSAFE: &[char] = &['&', '^'];

const RESERVED_NAMES: &[&str] = &[
    "NONE",
    "Administrator",
    "Guest",
    "DefaultAccount",
    "WDAGUtilityAccount",
    "defaultuser0",
    "SYSTEM",
    "LocalService",
    "NetworkService",
    "Everyone",
    "Administrators",
    "Users",
    "Guests",
    "Power Users",
    "Account Operators",
    "Backup Operators",
    "Cryptographic Operators",
    "Distributed COM Users",
    "Event Log Readers",
    "Hyper-V Administrators",
    "IIS_IUSRS",
    "Network Configuration Operators",
    "Performance Log Users",
    "Performance Monitor Users",
    "Print Operators",
    "Remote Desktop Users",
    "Remote Management Users",
    "Replicator",
    "System Managed Accounts Group",
    "Device Owners",
    "Access Control Assistance Operators",
    "CON",
    "PRN",
    "AUX",
    "NUL",
];

fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

fn is_device_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let b = upper.as_bytes();
    b.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT")) && (b'1'..=b'9').contains(&b[3])
}

pub fn validate_local_account_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Enter a user name.".to_string());
    }
    if let Some(c) = name.chars().find(|c| c.is_control() || is_format_char(*c)) {
        return Err(format!("The user name contains an invisible control character (U+{:04X}).", c as u32));
    }
    if name.starts_with(char::is_whitespace) || name.ends_with(char::is_whitespace) {
        return Err("The user name cannot start or end with a space.".to_string());
    }
    if name.encode_utf16().count() > MAX_LOCAL_ACCOUNT_NAME {
        return Err(format!("The user name can have at most {MAX_LOCAL_ACCOUNT_NAME} characters."));
    }
    if let Some(c) = name.chars().find(|c| WINDOWS_FORBIDDEN.contains(c)) {
        return Err(format!(
            "Windows does not allow {c} in a user name. These characters are not allowed: / \\ [ ] : | < > + = ; , ? * % @ \""
        ));
    }
    if let Some(c) = name.chars().find(|c| COMMAND_UNSAFE.contains(c)) {
        return Err(format!(
            "Ingot does not accept {c} in a user name, because the name is also used in a setup command."
        ));
    }
    if name.chars().all(|c| c == '.' || c.is_whitespace()) {
        return Err("The user name cannot consist only of periods and spaces.".to_string());
    }
    if name.ends_with('.') {
        return Err("The user name cannot end with a period.".to_string());
    }
    if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(name)) || is_device_name(name) {
        return Err(format!("\"{name}\" is reserved by Windows. Choose another user name."));
    }
    Ok(())
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

struct Xml {
    out: String,
    depth: usize,
}

impl Xml {
    fn indent(&mut self) {
        for _ in 0..self.depth {
            self.out.push_str("    ");
        }
    }

    fn open(&mut self, tag: &str, attrs: &[(&str, &str)]) {
        self.indent();
        self.out.push('<');
        self.out.push_str(tag);
        for (k, v) in attrs {
            self.out.push_str(&format!(" {k}=\"{}\"", escape(v)));
        }
        self.out.push_str(">\n");
        self.depth += 1;
    }

    fn close(&mut self, tag: &str) {
        self.depth -= 1;
        self.indent();
        self.out.push_str(&format!("</{tag}>\n"));
    }

    fn leaf(&mut self, tag: &str, text: &str) {
        self.indent();
        self.out.push_str(&format!("<{tag}>{}</{tag}>\n", escape(text)));
    }

    fn component(&mut self, name: &str, arch: WinArch) {
        self.open(
            "component",
            &[
                ("name", name),
                ("processorArchitecture", arch.processor_architecture()),
                ("publicKeyToken", PUBLIC_KEY_TOKEN),
                ("language", "neutral"),
                ("versionScope", "nonSxS"),
            ],
        );
    }

    fn run_synchronous(&mut self, commands: &[(&str, &str)]) {
        self.open("RunSynchronous", &[]);
        for (i, (path, description)) in commands.iter().enumerate() {
            self.open("RunSynchronousCommand", &[("wcm:action", "add")]);
            self.leaf("Order", &(i + 1).to_string());
            self.leaf("Path", path);
            self.leaf("Description", description);
            self.close("RunSynchronousCommand");
        }
        self.close("RunSynchronous");
    }
}

fn invalid(msg: String) -> Error {
    Error::System(format!("Windows setup options: {msg}"))
}

fn winpe_input_locale(full: &str, ui_language: &str) -> String {
    let keyboards: Vec<&str> =
        full.split(';').filter(|p| regional::is_input_profile(p) && !regional::is_ime_profile(p)).collect();
    if !keyboards.is_empty() {
        return keyboards.join(";");
    }
    regional::default_input_profile(ui_language)
        .filter(|p| !regional::is_ime_profile(p))
        .unwrap_or(regional::FALLBACK_INPUT_PROFILE)
        .to_string()
}

pub fn autounattend_xml(
    opts: &WindowsSetupOptions,
    arch: WinArch,
    image_ui_language: &str,
) -> Result<Option<String>, Error> {
    if !opts.any() {
        return Ok(None);
    }
    let account = match &opts.local_account {
        Some(name) => {
            validate_local_account_name(name).map_err(invalid)?;
            Some(name.as_str())
        }
        None => None,
    };
    let regional = match &opts.regional {
        Some(r) => {
            let ui = regional::windows_locale(image_ui_language.trim()).ok_or_else(|| {
                invalid(format!(
                    "the Windows image language \"{}\" is not a Windows locale name.",
                    image_ui_language.chars().take(32).collect::<String>()
                ))
            })?;
            Some((regional::checked(r).map_err(invalid)?, ui))
        }
        None => None,
    };
    let local = opts.allow_local_account || account.is_some();

    let mut x = Xml { out: String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n"), depth: 0 };
    x.open("unattend", &[("xmlns", UNATTEND_NAMESPACE), ("xmlns:wcm", WCM_NAMESPACE)]);

    if regional.is_some() || opts.bypass_hardware_checks {
        x.open("settings", &[("pass", "windowsPE")]);
        if let Some((r, ui)) = &regional {
            x.component("Microsoft-Windows-International-Core-WinPE", arch);
            x.open("SetupUILanguage", &[]);
            x.leaf("UILanguage", ui);
            x.close("SetupUILanguage");
            x.leaf("InputLocale", &winpe_input_locale(&r.input_locale, ui));
            x.leaf("SystemLocale", &r.system_locale);
            x.leaf("UILanguage", ui);
            x.leaf("UserLocale", &r.user_locale);
            x.close("component");
        }
        if opts.bypass_hardware_checks {
            x.component("Microsoft-Windows-Setup", arch);
            x.run_synchronous(&LAB_CONFIG_COMMANDS);
            x.close("component");
        }
        x.close("settings");
    }

    if local || opts.disable_device_encryption {
        x.open("settings", &[("pass", "specialize")]);
        let mut commands = Vec::new();
        if local {
            commands.push(BYPASS_NRO_COMMAND);
        }
        if opts.disable_device_encryption {
            commands.push(PREVENT_DEVICE_ENCRYPTION_COMMAND);
        }
        x.component("Microsoft-Windows-Deployment", arch);
        x.run_synchronous(&commands);
        x.close("component");
        if opts.disable_device_encryption {
            x.component("Microsoft-Windows-SecureStartup-FilterDriver", arch);
            x.leaf("PreventDeviceEncryption", "true");
            x.close("component");
        }
        x.close("settings");
    }

    let time_zone = regional.as_ref().map(|(r, _)| r.time_zone.as_str()).filter(|t| !t.is_empty());
    if regional.is_some() || local || opts.skip_privacy_questions {
        x.open("settings", &[("pass", "oobeSystem")]);
        if let Some((r, ui)) = &regional {
            x.component("Microsoft-Windows-International-Core", arch);
            x.leaf("InputLocale", &r.input_locale);
            x.leaf("SystemLocale", &r.system_locale);
            x.leaf("UILanguage", ui);
            x.leaf("UserLocale", &r.user_locale);
            x.close("component");
        }
        if local || opts.skip_privacy_questions || time_zone.is_some() {
            x.component("Microsoft-Windows-Shell-Setup", arch);
            if let Some(name) = account {
                let change = password_change_command(name);
                let commands = [PASSWORD_AGE_COMMAND, (change.as_str(), "Ask for a new password at the next sign-in")];
                x.open("FirstLogonCommands", &[]);
                for (i, (line, description)) in commands.iter().enumerate() {
                    x.open("SynchronousCommand", &[("wcm:action", "add")]);
                    x.leaf("CommandLine", line);
                    x.leaf("Description", description);
                    x.leaf("Order", &(i + 1).to_string());
                    x.close("SynchronousCommand");
                }
                x.close("FirstLogonCommands");
            }
            if local || opts.skip_privacy_questions {
                x.open("OOBE", &[]);
                if local {
                    x.leaf("HideOnlineAccountScreens", "true");
                }
                if opts.skip_privacy_questions {
                    x.leaf("ProtectYourPC", "3");
                }
                x.close("OOBE");
            }
            if let Some(tz) = time_zone {
                x.leaf("TimeZone", tz);
            }
            if let Some(name) = account {
                x.open("UserAccounts", &[]);
                x.open("LocalAccounts", &[]);
                x.open("LocalAccount", &[("wcm:action", "add")]);
                x.open("Password", &[]);
                x.leaf("Value", "");
                x.leaf("PlainText", "true");
                x.close("Password");
                x.leaf("Group", LOCAL_ACCOUNT_GROUP);
                x.leaf("Name", name);
                x.close("LocalAccount");
                x.close("LocalAccounts");
                x.close("UserAccounts");
            }
            x.close("component");
        }
        x.close("settings");
    }

    x.close("unattend");
    Ok(Some(x.out))
}

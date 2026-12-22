use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ingot_core::regional::{self, LinuxFacts, MacFacts, MacInputSource, RegionalSettings};
use ingot_core::unattend::{self, WinArch, WindowsSetupOptions, autounattend_xml, validate_local_account_name};
use roxmltree::{Document, Node};
use sha2::{Digest, Sha256};

const NS: &str = "urn:schemas-microsoft-com:unattend";
const WCM: &str = "http://schemas.microsoft.com/WMIConfig/2002/State";
const PASSES: [&str; 8] =
    ["offlineServicing", "windowsPE", "generalize", "specialize", "auditSystem", "auditUser", "oobeSystem", "oobeUser"];
const ARCHES: [WinArch; 3] = [WinArch::X64, WinArch::Arm64, WinArch::X86];
const GROUPS: [&str; 16] = [
    "AccountOperators",
    "Administrators",
    "BackupOperators",
    "CryptoOperators",
    "DCOMUsers",
    "Guests",
    "IUsers",
    "NetworkConfigurationOperators",
    "PerfLoggingUsers",
    "PerfMonitoringUsers",
    "PowerUsers",
    "PrintOperators",
    "RemoteDesktopUsers",
    "Replicator",
    "SystemOperators",
    "Users",
];

#[derive(Clone, Copy, Debug)]
enum Ty {
    Complex,
    List { key: &'static str, required: &'static [&'static str] },
    Str { empty: bool, max: usize, forbidden: &'static str },
    Bool,
    Int { min: i64, max: i64 },
    Enum(&'static [&'static str]),
    Locale { empty: bool },
    InputLocale,
    TimeZone,
    Groups,
}

struct Setting {
    path: &'static str,
    passes: &'static [&'static str],
    ty: Ty,
}

struct Component {
    name: &'static str,
    settings: &'static [Setting],
}

const WINPE: &[&str] = &["windowsPE"];
const DEPLOY: &[&str] = &["auditUser", "specialize"];
const INTL: &[&str] = &["oobeSystem", "specialize"];
const OOBE: &[&str] = &["oobeSystem"];
const ACCOUNTS: &[&str] = &["auditSystem", "oobeSystem"];
const TZ: &[&str] = &["auditSystem", "oobeSystem", "specialize"];
const BITLOCKER: &[&str] = &["offlineServicing", "specialize", "auditSystem", "oobeSystem"];
const NO_LIMIT: usize = usize::MAX;
const NAME_FORBIDDEN: &str = "/\\[]:|<>+=;,?*%@";

const fn s(path: &'static str, passes: &'static [&'static str], ty: Ty) -> Setting {
    Setting { path, passes, ty }
}

const COMPONENTS: &[Component] = &[
    Component {
        name: "Microsoft-Windows-Setup",
        settings: &[
            s("RunSynchronous", WINPE, Ty::Complex),
            s("RunSynchronous/RunSynchronousCommand", WINPE, Ty::List { key: "Order", required: &["Order", "Path"] }),
            s("RunSynchronous/RunSynchronousCommand/Order", WINPE, Ty::Int { min: 1, max: 500 }),
            s(
                "RunSynchronous/RunSynchronousCommand/Path",
                WINPE,
                Ty::Str { empty: false, max: NO_LIMIT, forbidden: "" },
            ),
            s(
                "RunSynchronous/RunSynchronousCommand/Description",
                WINPE,
                Ty::Str { empty: true, max: NO_LIMIT, forbidden: "" },
            ),
        ],
    },
    Component {
        name: "Microsoft-Windows-Deployment",
        settings: &[
            s("RunSynchronous", DEPLOY, Ty::Complex),
            s("RunSynchronous/RunSynchronousCommand", DEPLOY, Ty::List { key: "Order", required: &["Order", "Path"] }),
            s("RunSynchronous/RunSynchronousCommand/Order", DEPLOY, Ty::Int { min: 1, max: 500 }),
            s("RunSynchronous/RunSynchronousCommand/Path", DEPLOY, Ty::Str { empty: false, max: 259, forbidden: "" }),
            s(
                "RunSynchronous/RunSynchronousCommand/Description",
                DEPLOY,
                Ty::Str { empty: false, max: 259, forbidden: "" },
            ),
        ],
    },
    Component {
        name: "Microsoft-Windows-International-Core-WinPE",
        settings: &[
            s("InputLocale", WINPE, Ty::InputLocale),
            s("SetupUILanguage", WINPE, Ty::Complex),
            s("SetupUILanguage/UILanguage", WINPE, Ty::Locale { empty: false }),
            s("SystemLocale", WINPE, Ty::Locale { empty: true }),
            s("UILanguage", WINPE, Ty::Locale { empty: true }),
            s("UserLocale", WINPE, Ty::Locale { empty: true }),
        ],
    },
    Component {
        name: "Microsoft-Windows-International-Core",
        settings: &[
            s("InputLocale", INTL, Ty::InputLocale),
            s("SystemLocale", INTL, Ty::Locale { empty: true }),
            s("UILanguage", INTL, Ty::Locale { empty: true }),
            s("UserLocale", INTL, Ty::Locale { empty: true }),
        ],
    },
    Component {
        name: "Microsoft-Windows-Shell-Setup",
        settings: &[
            s("OOBE", OOBE, Ty::Complex),
            s("OOBE/HideOnlineAccountScreens", OOBE, Ty::Bool),
            s("OOBE/HideWirelessSetupInOOBE", OOBE, Ty::Bool),
            s("OOBE/ProtectYourPC", OOBE, Ty::Enum(&["1", "2", "3"])),
            s("TimeZone", TZ, Ty::TimeZone),
            s("UserAccounts", ACCOUNTS, Ty::Complex),
            s("UserAccounts/LocalAccounts", ACCOUNTS, Ty::Complex),
            s("UserAccounts/LocalAccounts/LocalAccount", ACCOUNTS, Ty::List { key: "Name", required: &["Name"] }),
            s(
                "UserAccounts/LocalAccounts/LocalAccount/Name",
                ACCOUNTS,
                Ty::Str { empty: false, max: 256, forbidden: NAME_FORBIDDEN },
            ),
            s("UserAccounts/LocalAccounts/LocalAccount/Group", ACCOUNTS, Ty::Groups),
            s(
                "UserAccounts/LocalAccounts/LocalAccount/DisplayName",
                ACCOUNTS,
                Ty::Str { empty: true, max: 256, forbidden: "" },
            ),
            s("UserAccounts/LocalAccounts/LocalAccount/Password", ACCOUNTS, Ty::Complex),
            s(
                "UserAccounts/LocalAccounts/LocalAccount/Password/Value",
                ACCOUNTS,
                Ty::Str { empty: true, max: NO_LIMIT, forbidden: "" },
            ),
            s("UserAccounts/LocalAccounts/LocalAccount/Password/PlainText", ACCOUNTS, Ty::Bool),
            s("FirstLogonCommands", OOBE, Ty::Complex),
            s(
                "FirstLogonCommands/SynchronousCommand",
                OOBE,
                Ty::List { key: "Order", required: &["Order", "CommandLine"] },
            ),
            s(
                "FirstLogonCommands/SynchronousCommand/CommandLine",
                OOBE,
                Ty::Str { empty: true, max: 1024, forbidden: "" },
            ),
            s(
                "FirstLogonCommands/SynchronousCommand/Description",
                OOBE,
                Ty::Str { empty: true, max: 256, forbidden: "" },
            ),
            s("FirstLogonCommands/SynchronousCommand/Order", OOBE, Ty::Int { min: 1, max: 500 }),
            s("FirstLogonCommands/SynchronousCommand/RequiresUserInput", OOBE, Ty::Bool),
        ],
    },
    Component {
        name: "Microsoft-Windows-SecureStartup-FilterDriver",
        settings: &[s("PreventDeviceEncryption", BITLOCKER, Ty::Bool)],
    },
];

fn is_language_region(v: &str) -> bool {
    let parts: Vec<&str> = v.split('-').collect();
    parts.len() >= 2
        && parts.len() <= 3
        && (2..=3).contains(&parts[0].len())
        && parts[0].bytes().all(|b| b.is_ascii_alphabetic())
        && parts.iter().skip(1).all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

fn text(n: Node) -> String {
    n.children().filter(|c| c.is_text()).map(|c| c.text().unwrap_or("")).collect()
}

fn element_children<'a, 'i>(n: Node<'a, 'i>) -> Vec<Node<'a, 'i>> {
    n.children().filter(|c| c.is_element()).collect()
}

fn check_value(path: &str, ty: Ty, v: &str, errors: &mut Vec<String>) {
    let mut bad = |why: &str| errors.push(format!("{path}: {why} ({v:?})"));
    match ty {
        Ty::Complex | Ty::List { .. } => unreachable!(),
        Ty::Str { empty, max, forbidden } => {
            if !empty && v.is_empty() {
                bad("empty value not supported");
            }
            if v.encode_utf16().count() > max {
                bad("too long");
            }
            if v.chars().any(|c| forbidden.contains(c)) {
                bad("forbidden character");
            }
        }
        Ty::Bool => {
            if v != "true" && v != "false" {
                bad("not true/false");
            }
        }
        Ty::Int { min, max } => match v.parse::<i64>() {
            Ok(n) if (min..=max).contains(&n) => {}
            _ => bad("integer out of range"),
        },
        Ty::Enum(values) => {
            if !values.contains(&v) {
                bad("value not allowed");
            }
        }
        Ty::Locale { empty } => {
            if v.is_empty() {
                if !empty {
                    bad("empty value not supported");
                }
            } else if !is_language_region(v) || regional::windows_locale(v).is_none() {
                bad("not a Windows language-region name");
            }
        }
        Ty::InputLocale => {
            if !v.is_empty() {
                for item in v.split(';') {
                    if !regional::is_input_profile(item) && regional::windows_locale(item).is_none() {
                        bad("not an input profile or language name");
                    }
                }
            }
        }
        Ty::TimeZone => {
            if v.encode_utf16().count() > 256 || regional::windows_time_zone(v) != Some(v) {
                bad("not a Windows time zone ID");
            }
        }
        Ty::Groups => {
            if v.encode_utf16().count() > 256 || !v.split(';').all(|g| GROUPS.contains(&g)) {
                bad("not a language-neutral group name");
            }
        }
    }
}

fn walk(component: &Component, pass: &str, prefix: &str, node: Node, errors: &mut Vec<String>, seen: &mut Vec<String>) {
    let mut singles = BTreeSet::new();
    let mut keys: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for child in element_children(node) {
        let name = child.tag_name().name();
        let path = if prefix.is_empty() { name.to_string() } else { format!("{prefix}/{name}") };
        let where_ = format!("{}/{}/{}", pass, component.name, path);
        if child.tag_name().namespace() != Some(NS) {
            errors.push(format!("{where_}: element outside the unattend namespace"));
        }
        let Some(setting) = component.settings.iter().find(|st| st.path == path) else {
            errors.push(format!("{where_}: not a documented setting of this component"));
            continue;
        };
        if !setting.passes.contains(&pass) {
            errors.push(format!("{where_}: not valid in the {pass} pass"));
        }
        seen.push(format!("{pass}/{}/{path}", component.name));
        let attrs: Vec<_> = child.attributes().collect();
        match setting.ty {
            Ty::List { key, required } => {
                let ok = attrs.len() == 1
                    && attrs[0].namespace() == Some(WCM)
                    && attrs[0].name() == "action"
                    && attrs[0].value() == "add";
                if !ok {
                    errors.push(format!("{where_}: list item without exactly wcm:action=\"add\""));
                }
                for r in required {
                    if !element_children(child).iter().any(|c| c.tag_name().name() == *r) {
                        errors.push(format!("{where_}: missing {r}"));
                    }
                }
                let key_value = element_children(child)
                    .into_iter()
                    .find(|c| c.tag_name().name() == key)
                    .map(text)
                    .unwrap_or_default();
                if !keys.entry(path.clone()).or_default().insert(key_value.clone()) {
                    errors.push(format!("{where_}: duplicate {key} {key_value:?}"));
                }
                walk(component, pass, &path, child, errors, seen);
            }
            Ty::Complex => {
                if !attrs.is_empty() {
                    errors.push(format!("{where_}: unexpected attributes"));
                }
                if !text(child).trim().is_empty() {
                    errors.push(format!("{where_}: complex setting with text"));
                }
                if !singles.insert(path.clone()) {
                    errors.push(format!("{where_}: repeated"));
                }
                walk(component, pass, &path, child, errors, seen);
            }
            ty => {
                if !attrs.is_empty() {
                    errors.push(format!("{where_}: unexpected attributes"));
                }
                if !element_children(child).is_empty() {
                    errors.push(format!("{where_}: simple setting with child elements"));
                }
                if !singles.insert(path.clone()) {
                    errors.push(format!("{where_}: repeated"));
                }
                check_value(&where_, ty, &text(child), errors);
            }
        }
    }
}

struct Checked {
    seen: BTreeSet<String>,
    values: BTreeMap<String, Vec<String>>,
}

fn validate(xml: &str, arch: WinArch) -> Result<Checked, Vec<String>> {
    let mut errors = Vec::new();
    if !xml.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n") {
        errors.push("missing XML declaration with UTF-8 encoding".to_string());
    }
    let doc = match Document::parse(xml) {
        Ok(d) => d,
        Err(e) => return Err(vec![format!("not well-formed: {e}")]),
    };
    let root = doc.root_element();
    if root.tag_name().name() != "unattend" || root.tag_name().namespace() != Some(NS) {
        errors.push("root element is not unattend in the unattend namespace".to_string());
    }
    if root.lookup_namespace_uri(Some("wcm")) != Some(WCM) {
        errors.push("wcm namespace is not declared on the root".to_string());
    }
    if root.attributes().count() != 0 {
        errors.push("unexpected attributes on unattend".to_string());
    }
    let mut seen = Vec::new();
    let mut passes_seen = BTreeSet::new();
    let mut last_pass = 0;
    for settings in element_children(root) {
        if settings.tag_name().name() != "settings" || settings.tag_name().namespace() != Some(NS) {
            errors.push(format!("unexpected element {:?} under unattend", settings.tag_name().name()));
            continue;
        }
        let pass = settings.attribute("pass").unwrap_or("");
        let Some(index) = PASSES.iter().position(|p| *p == pass) else {
            errors.push(format!("unknown pass {pass:?}"));
            continue;
        };
        if !passes_seen.insert(pass) {
            errors.push(format!("pass {pass} appears twice"));
        }
        if index < last_pass {
            errors.push(format!("pass {pass} is out of order"));
        }
        last_pass = index;
        if settings.attributes().count() != 1 {
            errors.push(format!("settings {pass}: unexpected attributes"));
        }
        let mut components_seen = BTreeSet::new();
        for comp in element_children(settings) {
            if comp.tag_name().name() != "component" || comp.tag_name().namespace() != Some(NS) {
                errors.push(format!("{pass}: unexpected element {:?}", comp.tag_name().name()));
                continue;
            }
            let name = comp.attribute("name").unwrap_or("");
            let expected = [
                ("name", name),
                ("processorArchitecture", arch.processor_architecture()),
                ("publicKeyToken", "31bf3856ad364e35"),
                ("language", "neutral"),
                ("versionScope", "nonSxS"),
            ];
            let attrs: BTreeMap<&str, &str> =
                comp.attributes().filter(|a| a.namespace().is_none()).map(|a| (a.name(), a.value())).collect();
            if attrs.len() != expected.len() || comp.attributes().count() != expected.len() {
                errors.push(format!("{pass}/{name}: wrong set of component attributes {attrs:?}"));
            }
            for (k, v) in expected {
                if attrs.get(k) != Some(&v) {
                    errors.push(format!("{pass}/{name}: attribute {k} is {:?}, expected {v:?}", attrs.get(k)));
                }
            }
            if !components_seen.insert(name.to_string()) {
                errors.push(format!("{pass}/{name}: component appears twice in the pass"));
            }
            let Some(component) = COMPONENTS.iter().find(|c| c.name == name) else {
                errors.push(format!("{pass}: unknown component {name:?}"));
                continue;
            };
            if element_children(comp).is_empty() {
                errors.push(format!("{pass}/{name}: empty component"));
            }
            walk(component, pass, "", comp, &mut errors, &mut seen);
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let mut values: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for settings in element_children(root) {
        let pass = settings.attribute("pass").unwrap_or("");
        for comp in element_children(settings) {
            let name = comp.attribute("name").unwrap_or("");
            collect(&format!("{pass}/{name}"), comp, &mut values);
        }
    }
    Ok(Checked { seen: seen.into_iter().collect(), values })
}

fn collect(prefix: &str, node: Node, values: &mut BTreeMap<String, Vec<String>>) {
    for child in element_children(node) {
        let path = format!("{prefix}/{}", child.tag_name().name());
        if element_children(child).is_empty() {
            values.entry(path).or_default().push(text(child));
        } else {
            collect(&path, child, values);
        }
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

fn out_dir(name: &str) -> PathBuf {
    let dir = repo_root().join("test-out").join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn xmllint(args: &[&str], file: &Path) -> Result<(), String> {
    let out = Command::new("xmllint")
        .args(args)
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|e| panic!("xmllint is required for these tests (libxml2-utils): {e}"));
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
    }
}

fn mac_like_regional() -> RegionalSettings {
    regional::regional_from_mac_facts(&this_mac_facts()).unwrap()
}

fn this_mac_facts() -> MacFacts {
    let layout = |name: &str| MacInputSource {
        kind: "Keyboard Layout".to_string(),
        layout_name: Some(name.to_string()),
        ..Default::default()
    };
    let other = |bundle: &str| MacInputSource {
        kind: "Non Keyboard Input Method".to_string(),
        bundle_id: Some(bundle.to_string()),
        ..Default::default()
    };
    MacFacts {
        apple_locale: Some("en_UA".to_string()),
        apple_languages: vec!["en-UA".to_string(), "uk-UA".to_string(), "ru-UA".to_string()],
        input_sources: vec![
            layout("ABC"),
            layout("Ukrainian-PC"),
            other("com.apple.CharacterPaletteIM"),
            layout("Russian"),
            other("com.apple.PressAndHold"),
        ],
        time_zone: Some("Europe/Kiev".to_string()),
    }
}

const ACCOUNT: &str = "Користувач";

fn options(bits: u32) -> WindowsSetupOptions {
    WindowsSetupOptions {
        bypass_hardware_checks: bits & 1 != 0,
        allow_local_account: bits & 2 != 0,
        local_account: (bits & 4 != 0).then(|| ACCOUNT.to_string()),
        regional: (bits & 8 != 0).then(mac_like_regional),
        skip_privacy_questions: bits & 16 != 0,
        disable_device_encryption: bits & 32 != 0,
    }
}

fn label(bits: u32, arch: WinArch) -> String {
    let names = ["hw", "nomsa", "acct", "region", "privacy", "nobitlocker"];
    let on: Vec<&str> = (0..6).filter(|i| bits & (1 << i) != 0).map(|i| names[i]).collect();
    let set = if on.is_empty() { "none".to_string() } else { on.join("+") };
    format!("{set}-{}", arch.processor_architecture())
}

fn expected_settings(o: &WindowsSetupOptions) -> BTreeSet<String> {
    let mut e = BTreeSet::new();
    let mut add = |p: &str| {
        e.insert(p.to_string());
    };
    let local = o.allow_local_account || o.local_account.is_some();
    if o.bypass_hardware_checks {
        for p in [
            "RunSynchronous",
            "RunSynchronous/RunSynchronousCommand",
            "RunSynchronous/RunSynchronousCommand/Order",
            "RunSynchronous/RunSynchronousCommand/Path",
            "RunSynchronous/RunSynchronousCommand/Description",
        ] {
            add(&format!("windowsPE/Microsoft-Windows-Setup/{p}"));
        }
    }
    if let Some(r) = &o.regional {
        for p in
            ["InputLocale", "SetupUILanguage", "SetupUILanguage/UILanguage", "SystemLocale", "UILanguage", "UserLocale"]
        {
            add(&format!("windowsPE/Microsoft-Windows-International-Core-WinPE/{p}"));
        }
        for p in ["InputLocale", "SystemLocale", "UILanguage", "UserLocale"] {
            add(&format!("oobeSystem/Microsoft-Windows-International-Core/{p}"));
        }
        if !r.time_zone.is_empty() {
            add("oobeSystem/Microsoft-Windows-Shell-Setup/TimeZone");
        }
    }
    if local || o.disable_device_encryption {
        for p in [
            "RunSynchronous",
            "RunSynchronous/RunSynchronousCommand",
            "RunSynchronous/RunSynchronousCommand/Order",
            "RunSynchronous/RunSynchronousCommand/Path",
            "RunSynchronous/RunSynchronousCommand/Description",
        ] {
            add(&format!("specialize/Microsoft-Windows-Deployment/{p}"));
        }
    }
    if o.disable_device_encryption {
        add("specialize/Microsoft-Windows-SecureStartup-FilterDriver/PreventDeviceEncryption");
    }
    if local || o.skip_privacy_questions {
        add("oobeSystem/Microsoft-Windows-Shell-Setup/OOBE");
    }
    if local {
        add("oobeSystem/Microsoft-Windows-Shell-Setup/OOBE/HideOnlineAccountScreens");
    }
    if o.skip_privacy_questions {
        add("oobeSystem/Microsoft-Windows-Shell-Setup/OOBE/ProtectYourPC");
    }
    if o.local_account.is_some() {
        for p in [
            "UserAccounts",
            "UserAccounts/LocalAccounts",
            "UserAccounts/LocalAccounts/LocalAccount",
            "UserAccounts/LocalAccounts/LocalAccount/Name",
            "UserAccounts/LocalAccounts/LocalAccount/Group",
            "UserAccounts/LocalAccounts/LocalAccount/Password",
            "UserAccounts/LocalAccounts/LocalAccount/Password/Value",
            "UserAccounts/LocalAccounts/LocalAccount/Password/PlainText",
            "FirstLogonCommands",
            "FirstLogonCommands/SynchronousCommand",
            "FirstLogonCommands/SynchronousCommand/CommandLine",
            "FirstLogonCommands/SynchronousCommand/Description",
            "FirstLogonCommands/SynchronousCommand/Order",
        ] {
            add(&format!("oobeSystem/Microsoft-Windows-Shell-Setup/{p}"));
        }
    }
    e
}

fn values<'a>(c: &'a Checked, path: &str) -> Vec<&'a str> {
    c.values.get(path).map(|v| v.iter().map(String::as_str).collect()).unwrap_or_default()
}

fn check_semantics(o: &WindowsSetupOptions, c: &Checked, ui: &str) {
    let local = o.allow_local_account || o.local_account.is_some();
    let setup_paths = values(c, "windowsPE/Microsoft-Windows-Setup/RunSynchronous/RunSynchronousCommand/Path");
    if o.bypass_hardware_checks {
        assert_eq!(setup_paths, unattend::LAB_CONFIG_COMMANDS.iter().map(|(p, _)| *p).collect::<Vec<_>>());
        assert_eq!(
            values(c, "windowsPE/Microsoft-Windows-Setup/RunSynchronous/RunSynchronousCommand/Order"),
            ["1", "2", "3"]
        );
    }
    let deploy = values(c, "specialize/Microsoft-Windows-Deployment/RunSynchronous/RunSynchronousCommand/Path");
    let mut expected_deploy = Vec::new();
    if local {
        expected_deploy.push(unattend::BYPASS_NRO_COMMAND.0);
    }
    if o.disable_device_encryption {
        expected_deploy.push(unattend::PREVENT_DEVICE_ENCRYPTION_COMMAND.0);
    }
    assert_eq!(deploy, expected_deploy);
    if o.disable_device_encryption {
        assert_eq!(
            values(c, "specialize/Microsoft-Windows-SecureStartup-FilterDriver/PreventDeviceEncryption"),
            ["true"]
        );
    }
    if local {
        assert_eq!(values(c, "oobeSystem/Microsoft-Windows-Shell-Setup/OOBE/HideOnlineAccountScreens"), ["true"]);
    }
    if o.skip_privacy_questions {
        assert_eq!(values(c, "oobeSystem/Microsoft-Windows-Shell-Setup/OOBE/ProtectYourPC"), ["3"]);
    }
    if let Some(name) = &o.local_account {
        let base = "oobeSystem/Microsoft-Windows-Shell-Setup/UserAccounts/LocalAccounts/LocalAccount";
        assert_eq!(values(c, &format!("{base}/Name")), [name.as_str()]);
        assert_eq!(values(c, &format!("{base}/Group")), ["Administrators"]);
        assert_eq!(values(c, &format!("{base}/Password/Value")), [""]);
        assert_eq!(values(c, &format!("{base}/Password/PlainText")), ["true"]);
        let lines =
            values(c, "oobeSystem/Microsoft-Windows-Shell-Setup/FirstLogonCommands/SynchronousCommand/CommandLine");
        assert_eq!(
            lines,
            [
                "net.exe accounts /maxpwage:unlimited".to_string(),
                format!("net.exe user \"{name}\" /logonpasswordchg:yes")
            ]
        );
    }
    if let Some(r) = &o.regional {
        let r = regional::checked(r).unwrap();
        let pe = "windowsPE/Microsoft-Windows-International-Core-WinPE";
        assert_eq!(values(c, &format!("{pe}/SetupUILanguage/UILanguage")), [ui]);
        assert_eq!(values(c, &format!("{pe}/UILanguage")), [ui]);
        assert_eq!(values(c, &format!("{pe}/UserLocale")), [r.user_locale.as_str()]);
        assert_eq!(values(c, &format!("{pe}/SystemLocale")), [r.system_locale.as_str()]);
        let pe_input = values(c, &format!("{pe}/InputLocale"));
        assert!(!pe_input[0].contains('{'), "Windows PE gets keyboard layouts only: {pe_input:?}");
        let oobe = "oobeSystem/Microsoft-Windows-International-Core";
        assert_eq!(values(c, &format!("{oobe}/UILanguage")), [ui]);
        assert_eq!(values(c, &format!("{oobe}/InputLocale")), [r.input_locale.as_str()]);
        assert_eq!(values(c, &format!("{oobe}/UserLocale")), [r.user_locale.as_str()]);
        assert_eq!(values(c, &format!("{oobe}/SystemLocale")), [r.system_locale.as_str()]);
        if !r.time_zone.is_empty() {
            assert_eq!(values(c, "oobeSystem/Microsoft-Windows-Shell-Setup/TimeZone"), [r.time_zone.as_str()]);
        }
    }
}

fn xsd_path() -> Option<PathBuf> {
    let path = std::env::var_os("INGOT_UNATTEND_XSD")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("test-out").join("unattend-xsd").join("unattend.xsd"));
    if path.is_file() {
        return Some(path);
    }
    if std::env::var_os("INGOT_REQUIRE_UNATTEND_XSD").is_some() {
        panic!("{} is missing; run python3 crates/ingot-core/data/fetch_unattend_xsd.py", path.display());
    }
    eprintln!(
        "NOTE: Microsoft's unattend schema not found at {}; XSD validation skipped. Run python3 crates/ingot-core/data/fetch_unattend_xsd.py",
        path.display()
    );
    None
}

fn libxml_compatible_xsd(original: &Path, dir: &Path) -> PathBuf {
    let bytes = std::fs::read(original).unwrap();
    let digest: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    eprintln!("unattend schema {} SHA-256 {digest}", original.display());
    let text = String::from_utf8(bytes).unwrap();
    let fixed = text.replace("value=\"^(", "value=\"(").replace(")$\"/>", ")\"/>");
    assert_eq!(fixed.matches("value=\"(").count() - text.matches("value=\"(").count(), 1);
    let path = dir.join("unattend-libxml.xsd");
    std::fs::write(&path, fixed).unwrap();
    path
}

#[test]
fn no_option_means_no_file() {
    for arch in ARCHES {
        assert_eq!(autounattend_xml(&WindowsSetupOptions::default(), arch, "en-US").unwrap(), None);
    }
    assert!(!WindowsSetupOptions::default().any());
}

#[test]
fn every_combination_and_architecture_is_valid() {
    let dir = out_dir("unattend-docs");
    let xsd = xsd_path().map(|p| libxml_compatible_xsd(&p, &dir));
    let mut count = 0;
    for bits in 0..64u32 {
        let o = options(bits);
        assert_eq!(o.any(), bits != 0);
        for arch in ARCHES {
            let xml = autounattend_xml(&o, arch, "en-US").unwrap();
            let Some(xml) = xml else {
                assert_eq!(bits, 0);
                continue;
            };
            let name = label(bits, arch);
            let checked = validate(&xml, arch).unwrap_or_else(|e| panic!("{name}:\n{}\n{xml}", e.join("\n")));
            assert_eq!(checked.seen, expected_settings(&o), "{name}");
            check_semantics(&o, &checked, "en-US");
            let file = dir.join(format!("{name}.xml"));
            std::fs::write(&file, &xml).unwrap();
            xmllint(&["--noout"], &file).unwrap_or_else(|e| panic!("{name}: xmllint: {e}"));
            if let Some(xsd) = &xsd {
                xmllint(&["--noout", "--schema", xsd.to_str().unwrap()], &file)
                    .unwrap_or_else(|e| panic!("{name}: schema: {e}"));
            }
            count += 1;
        }
    }
    assert_eq!(count, 63 * 3);
}

#[test]
fn official_schema_rejects_broken_envelopes() {
    let Some(original) = xsd_path() else { return };
    let dir = out_dir("unattend-broken");
    let xsd = libxml_compatible_xsd(&original, &dir);
    let good = autounattend_xml(&options(63), WinArch::X64, "en-US").unwrap().unwrap();
    let good_file = dir.join("good.xml");
    std::fs::write(&good_file, &good).unwrap();
    xmllint(&["--noout", "--schema", xsd.to_str().unwrap()], &good_file).unwrap();
    let broken = [
        good.replace("pass=\"specialize\"", "pass=\"specialise\""),
        good.replace("processorArchitecture=\"amd64\"", "processorArchitecture=\"amd65\""),
        good.replace("publicKeyToken=\"31bf3856ad364e35\"", "publicKeyToken=\"31bf3856ad364e3\""),
        good.replace("versionScope=\"nonSxS\"", "versionScope=\"sideBySide\""),
        good.replace(" language=\"neutral\"", ""),
        good.replace("<settings pass=\"oobeSystem\">", "<settings>"),
        good.replace("<settings pass=\"oobeSystem\">", "<setting pass=\"oobeSystem\">")
            .replace("</settings>\n</unattend>", "</setting>\n</unattend>"),
    ];
    for (i, b) in broken.iter().enumerate() {
        assert_ne!(b, &good, "mutation {i} did not apply");
        let file = dir.join(format!("broken-{i}.xml"));
        std::fs::write(&file, b).unwrap();
        assert!(
            xmllint(&["--noout", "--schema", xsd.to_str().unwrap()], &file).is_err(),
            "schema accepted mutation {i}"
        );
    }
}

#[test]
fn validator_rejects_broken_documents() {
    let o = options(63);
    let good = autounattend_xml(&o, WinArch::X64, "en-US").unwrap().unwrap();
    assert!(validate(&good, WinArch::X64).is_ok());
    assert!(validate(&good, WinArch::Arm64).is_err());
    let broken = [
        good.replace("pass=\"specialize\"", "pass=\"windowsPE\""),
        good.replace("versionScope=\"nonSxS\"", "versionScope=\"SxS\""),
        good.replace("31bf3856ad364e35", "31bf3856ad364e36"),
        good.replace("<Order>2</Order>", "<Order>1</Order>"),
        good.replace("<Order>3</Order>", "<Order>501</Order>"),
        good.replace("<ProtectYourPC>3</ProtectYourPC>", "<ProtectYourPC>4</ProtectYourPC>"),
        good.replace("<HideOnlineAccountScreens>true", "<HideOnlineAccountScreens>yes"),
        good.replace("<TimeZone>FLE Standard Time", "<TimeZone>Kyiv Standard Time"),
        good.replace("<Group>Administrators", "<Group>Administratoren"),
        good.replace(" wcm:action=\"add\"", ""),
        good.replace("<UserLocale>uk-UA", "<UserLocale>en-UA"),
        good.replace("<Description>Skip the TPM", "<Bogus>x</Bogus><Description>Skip the TPM"),
        good.replace("xmlns=\"urn:schemas-microsoft-com:unattend\"", "xmlns=\"urn:schemas-microsoft-com:unattended\""),
        good.replace("<SetupUILanguage>", "<SetupUILanguage>\n<UILanguage>en-US</UILanguage>"),
        good.replace(&format!("<Name>{ACCOUNT}</Name>"), "<Name>a@b</Name>"),
        good.replace("<InputLocale>0409:00000409", "<InputLocale>0409:0000040"),
    ];
    for (i, b) in broken.iter().enumerate() {
        assert_ne!(b, &good, "mutation {i} did not apply");
        assert!(validate(b, WinArch::X64).is_err(), "mutation {i} was accepted");
    }
}

#[test]
fn three_architectures_map_to_documented_names() {
    assert_eq!(WinArch::X64.processor_architecture(), "amd64");
    assert_eq!(WinArch::Arm64.processor_architecture(), "arm64");
    assert_eq!(WinArch::X86.processor_architecture(), "x86");
}

const HOSTILE_NAMES: &[&str] = &[
    "",
    " ",
    "...",
    ". .",
    "name.",
    " leading",
    "trailing ",
    "a<b",
    "a>b",
    "a&b",
    "a^b",
    "a\"b",
    "x\" /add & net user evil",
    "]]>",
    "</Name><Group>Administrators</Group><Name>x",
    "%USERNAME%",
    "a/b",
    "a\\b",
    "a[b]",
    "a:b",
    "a|b",
    "a+b",
    "a=b",
    "a;b",
    "a,b",
    "a?b",
    "a*b",
    "a@b",
    "tab\there",
    "new\nline",
    "nul\u{0}byte",
    "bidi\u{202E}txt",
    "zero\u{200B}width",
    "bom\u{FEFF}",
    "abcdefghijklmnopqrstu",
    "NONE",
    "none",
    "Administrator",
    "administrators",
    "Guest",
    "DefaultAccount",
    "WDAGUtilityAccount",
    "defaultuser0",
    "Users",
    "con",
    "PRN",
    "COM1",
    "lpt9",
];

#[test]
fn hostile_account_names_are_rejected_everywhere() {
    for name in HOSTILE_NAMES {
        let err = validate_local_account_name(name).expect_err(name);
        assert!(!err.is_empty());
        let o = WindowsSetupOptions { local_account: Some(name.to_string()), ..Default::default() };
        for arch in ARCHES {
            assert!(autounattend_xml(&o, arch, "en-US").is_err(), "{name:?} reached the XML");
        }
    }
}

#[test]
fn ordinary_account_names_survive_intact() {
    let names = [
        "Користувач",
        "José",
        "anna.k",
        "John Smith",
        "user_01",
        "O'Brien",
        "日本語ユーザー",
        "a-b",
        "abcdefghijklmnopqrst",
        "😀family",
        "Ünal (home)",
        "x",
    ];
    for name in names {
        validate_local_account_name(name).unwrap_or_else(|e| panic!("{name}: {e}"));
        let o = WindowsSetupOptions { local_account: Some(name.to_string()), ..Default::default() };
        let xml = autounattend_xml(&o, WinArch::X64, "en-US").unwrap().unwrap();
        let checked = validate(&xml, WinArch::X64).unwrap_or_else(|e| panic!("{name}: {}", e.join("\n")));
        check_semantics(&o, &checked, "en-US");
        let doc = Document::parse(&xml).unwrap();
        let names: Vec<&str> =
            doc.descendants().filter(|n| n.has_tag_name((NS, "Name"))).filter_map(|n| n.text()).collect();
        assert_eq!(names, [name]);
    }
    assert!(validate_local_account_name("abcdefghijklmnopqrstu").is_err());
    assert!(validate_local_account_name(&"й".repeat(20)).is_ok());
    assert!(validate_local_account_name(&"😀".repeat(11)).is_err());
}

fn regional_with(f: impl Fn(&mut RegionalSettings)) -> WindowsSetupOptions {
    let mut r = mac_like_regional();
    f(&mut r);
    WindowsSetupOptions { regional: Some(r), ..Default::default() }
}

#[test]
fn hostile_regional_values_are_rejected() {
    let cases: Vec<WindowsSetupOptions> = vec![
        regional_with(|r| r.input_locale = "0409:00000409</InputLocale><Evil/>".to_string()),
        regional_with(|r| r.input_locale = "0409:00000409;;".to_string()),
        regional_with(|r| r.input_locale = String::new()),
        regional_with(|r| r.input_locale = "0409:0000040G".to_string()),
        regional_with(|r| r.input_locale = "0409:{03B5835F-F03C-411B-9CE2-AA23E1171E36}".to_string()),
        regional_with(|r| {
            r.input_locale = (0..17).map(|i| format!("0409:{:08X}", 0x0409 + (i << 16))).collect::<Vec<_>>().join(";")
        }),
        regional_with(|r| r.user_locale = "en-US\"".to_string()),
        regional_with(|r| r.user_locale = "en-UA".to_string()),
        regional_with(|r| r.user_locale = "ru-UA".to_string()),
        regional_with(|r| r.user_locale = "en".to_string()),
        regional_with(|r| r.system_locale = "uk-UA<".to_string()),
        regional_with(|r| r.system_locale = String::new()),
        regional_with(|r| r.time_zone = "FLE Standard Time</TimeZone>".to_string()),
        regional_with(|r| r.time_zone = "Narnia Standard Time".to_string()),
        regional_with(|r| r.time_zone = "Europe/Kyiv".to_string()),
    ];
    for o in &cases {
        for arch in ARCHES {
            assert!(autounattend_xml(o, arch, "en-US").is_err(), "{:?}", o.regional);
        }
    }
    let good = regional_with(|_| {});
    for ui in ["", "en", "en-US<", "en-US\"/>", "qps-ploc", "english"] {
        assert!(autounattend_xml(&good, WinArch::X64, ui).is_err(), "{ui:?}");
    }
    let many = regional_with(|r| r.input_locale = vec!["0409:00000409"; 40].join(";"));
    let xml = autounattend_xml(&many, WinArch::X64, "en-US").unwrap().unwrap();
    assert!(xml.contains("<InputLocale>0409:00000409</InputLocale>"));
}

#[test]
fn regional_values_are_canonicalised() {
    let o = regional_with(|r| {
        r.user_locale = "UK-ua".to_string();
        r.system_locale = "uk-ua".to_string();
        r.input_locale = "0409:00000409; 0422:00020422 ;de-de".to_string();
        r.time_zone = "fle standard time".to_string();
    });
    let xml = autounattend_xml(&o, WinArch::Arm64, "EN-us").unwrap().unwrap();
    let c = validate(&xml, WinArch::Arm64).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    assert_eq!(values(&c, "oobeSystem/Microsoft-Windows-International-Core/UserLocale"), ["uk-UA"]);
    assert_eq!(
        values(&c, "oobeSystem/Microsoft-Windows-International-Core/InputLocale"),
        ["0409:00000409;0422:00020422;de-DE"]
    );
    assert_eq!(values(&c, "oobeSystem/Microsoft-Windows-International-Core/UILanguage"), ["en-US"]);
    assert_eq!(values(&c, "oobeSystem/Microsoft-Windows-Shell-Setup/TimeZone"), ["FLE Standard Time"]);
    assert_eq!(
        values(&c, "windowsPE/Microsoft-Windows-International-Core-WinPE/InputLocale"),
        ["0409:00000409;0422:00020422"]
    );
}

#[test]
fn windows_pe_gets_keyboards_only() {
    let o = regional_with(|r| {
        r.user_locale = "ja-JP".to_string();
        r.system_locale = "ja-JP".to_string();
        r.input_locale = regional::default_input_profile("ja-JP").unwrap().to_string();
    });
    let xml = autounattend_xml(&o, WinArch::X64, "ja-JP").unwrap().unwrap();
    let c = validate(&xml, WinArch::X64).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    assert_eq!(values(&c, "windowsPE/Microsoft-Windows-International-Core-WinPE/InputLocale"), ["0409:00000409"]);
    assert_eq!(
        values(&c, "oobeSystem/Microsoft-Windows-International-Core/InputLocale"),
        ["0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}"]
    );
}

#[test]
fn empty_time_zone_leaves_the_windows_default() {
    let o = regional_with(|r| r.time_zone = String::new());
    let xml = autounattend_xml(&o, WinArch::X64, "en-US").unwrap().unwrap();
    let c = validate(&xml, WinArch::X64).unwrap();
    assert!(!c.seen.iter().any(|s| s.contains("Shell-Setup")));
    assert_eq!(c.seen, expected_settings(&o));
}

#[test]
fn this_mac_maps_to_ukrainian_formats_and_three_keyboards() {
    let r = regional::regional_from_mac_facts(&this_mac_facts()).unwrap();
    assert_eq!(r.user_locale, "uk-UA");
    assert_eq!(r.system_locale, "uk-UA");
    assert_eq!(r.input_locale, "0409:00000409;0422:00020422;0419:00000419");
    assert_eq!(r.time_zone, "FLE Standard Time");
    assert!(r.source.contains("en_UA"), "{}", r.source);
    assert!(r.source.contains("Ukrainian-PC"), "{}", r.source);
    assert_eq!(regional::checked(&r).unwrap(), r);
}

#[test]
fn mac_locale_forms() {
    let facts = |locale: &str, langs: &[&str]| MacFacts {
        apple_locale: Some(locale.to_string()),
        apple_languages: langs.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    };
    let user =
        |locale: &str, langs: &[&str]| regional::regional_from_mac_facts(&facts(locale, langs)).unwrap().user_locale;
    assert_eq!(user("en_US", &["en-US"]), "en-US");
    assert_eq!(user("de_DE", &[]), "de-DE");
    assert_eq!(user("en_GB@rg=dezzzz", &[]), "en-US");
    assert_eq!(user("en_GB@rg=dezzzz", &["en-GB", "de-DE"]), "de-DE");
    assert_eq!(user("en_US@rg=gbzzzz", &[]), "en-GB");
    assert_eq!(user("zh-Hans_CN", &[]), "zh-CN");
    assert_eq!(user("zh-Hant_TW", &[]), "zh-TW");
    assert_eq!(user("sr-Latn_RS", &[]), "sr-Latn-RS");
    assert_eq!(user("pt_BR", &[]), "pt-BR");
    assert_eq!(user("es_419", &[]), "es-419");
    assert_eq!(user("en_UA", &["en-UA", "uk-UA"]), "uk-UA");
    assert_eq!(user("en_UA", &["en"]), "en-US");
    assert_eq!(user("es_XX", &[]), "es-ES");
    assert_eq!(user("sr_ZZ", &[]), "sr-Latn-RS");
    let r = regional::regional_from_mac_facts(&facts("en_US", &[])).unwrap();
    assert_eq!(r.input_locale, "0409:00000409");
    assert_eq!(r.time_zone, "");
    assert!(regional::regional_from_mac_facts(&MacFacts::default()).is_none());
}

fn source(kind: &str, name: Option<&str>, bundle: Option<&str>, mode: Option<&str>) -> MacInputSource {
    MacInputSource {
        kind: kind.to_string(),
        layout_name: name.map(str::to_string),
        bundle_id: bundle.map(str::to_string),
        input_mode: mode.map(str::to_string),
    }
}

#[test]
fn apple_input_sources_cover_the_required_languages() {
    let layouts = [
        ("U.S.", "0409:00000409"),
        ("ABC", "0409:00000409"),
        ("British", "0809:00000809"),
        ("British-PC", "0809:00000809"),
        ("German", "0407:00000407"),
        ("French", "040C:0000040C"),
        ("Ukrainian", "0422:00020422"),
        ("Ukrainian-PC", "0422:00020422"),
        ("Russian", "0419:00000419"),
        ("RussianWin", "0419:00000419"),
        ("Polish Pro", "0415:00000415"),
        ("PolishPro", "0415:00000415"),
        ("Polish", "0415:00010415"),
        ("Spanish", "0C0A:0000040A"),
        ("Spanish-ISO", "0C0A:0000040A"),
        ("Italian", "0410:00000410"),
        ("Portuguese", "0816:00000816"),
        ("Brazilian", "0416:00000416"),
        ("Czech", "0405:00000405"),
        ("Czech-QWERTY", "0405:00010405"),
        ("Turkish-QWERTY-PC", "041F:0000041F"),
        ("Turkish", "041F:0001041F"),
        ("Dvorak", "0409:00010409"),
        ("com.apple.keylayout.USInternational-PC", "0409:00020409"),
    ];
    for (name, expected) in layouts {
        assert_eq!(regional::input_profile_for_apple_layout(name), Some(expected), "{name}");
    }
    let methods = [
        (
            "com.apple.inputmethod.Japanese",
            "0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}",
        ),
        (
            "com.apple.inputmethod.Kotoeri.RomajiTyping",
            "0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}",
        ),
        (
            "com.apple.inputmethod.Korean.2SetKorean",
            "0412:{A028AE76-01B1-46C2-99C4-ACD9858AE02F}{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}",
        ),
        (
            "com.apple.inputmethod.SCIM.ITABC",
            "0804:{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}{FA550B04-5AD7-411F-A5AC-CA038EC515D7}",
        ),
        (
            "com.apple.inputmethod.SCIM.WBX",
            "0804:{6A498709-E00B-4C45-A018-8F9E4081AE40}{82590C13-F4DD-44F4-BA1D-8667246FDF8E}",
        ),
        (
            "com.apple.inputmethod.TCIM.Zhuyin",
            "0404:{B115690A-EA02-48D5-A231-E3578D2FDF80}{B2F9C502-1742-11D4-9790-0080C882687E}",
        ),
        (
            "com.apple.inputmethod.TCIM.Cangjie",
            "0404:{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}{4BDF9F03-C7D3-11D4-B2AB-0080C882687E}",
        ),
    ];
    for (id, expected) in methods {
        assert_eq!(regional::input_profile_for_apple_input_method(id), Some(expected), "{id}");
    }
    assert_eq!(regional::input_profile_for_apple_layout("Colemak"), None);
    assert_eq!(regional::input_profile_for_apple_input_method("com.apple.inputmethod.SCIMX"), None);
    let facts = MacFacts {
        apple_locale: Some("ja_JP".to_string()),
        input_sources: vec![
            source("Keyboard Layout", Some("Colemak"), None, None),
            source("Keyboard Input Method", None, Some("com.apple.inputmethod.Kotoeri.RomajiTyping"), None),
            source(
                "Input Mode",
                None,
                Some("com.apple.inputmethod.Kotoeri.RomajiTyping"),
                Some("com.apple.inputmethod.Japanese"),
            ),
            source("Keyboard Layout", Some("ABC"), None, None),
        ],
        ..Default::default()
    };
    let r = regional::regional_from_mac_facts(&facts).unwrap();
    assert_eq!(
        r.input_locale,
        "0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76};0409:00000409"
    );
    assert!(r.source.contains("Colemak (no Windows equivalent)"), "{}", r.source);
    let only_unknown = MacFacts {
        apple_locale: Some("uk_UA".to_string()),
        input_sources: vec![source("Keyboard Layout", Some("Colemak"), None, None)],
        ..Default::default()
    };
    assert_eq!(regional::regional_from_mac_facts(&only_unknown).unwrap().input_locale, "0422:00020422");
}

#[test]
fn xkb_layouts_cover_the_required_languages() {
    let cases = [
        ("us", "", "0409:00000409"),
        ("us", "dvorak", "0409:00010409"),
        ("us", "intl", "0409:00020409"),
        ("gb", "", "0809:00000809"),
        ("de", "nodeadkeys", "0407:00000407"),
        ("fr", "", "040C:0000040C"),
        ("ua", "", "0422:00020422"),
        ("ua", "phonetic", "0422:00020422"),
        ("ru", "", "0419:00000419"),
        ("ru", "phonetic", "0419:00020419"),
        ("pl", "", "0415:00000415"),
        ("es", "", "0C0A:0000040A"),
        ("it", "", "0410:00000410"),
        ("pt", "", "0816:00000816"),
        ("br", "", "0416:00000416"),
        ("cz", "", "0405:00000405"),
        ("cz", "qwerty", "0405:00010405"),
        ("tr", "", "041F:0000041F"),
        ("tr", "f", "041F:0001041F"),
        ("jp", "", "0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}"),
        ("kr", "", "0412:{A028AE76-01B1-46C2-99C4-ACD9858AE02F}{B5FE1F02-D5F2-4445-9C03-C568F23C99A1}"),
        ("cn", "", "0804:{81D4E9C9-1D3B-41BC-9E6C-4B40BF79E35E}{FA550B04-5AD7-411F-A5AC-CA038EC515D7}"),
        ("tw", "", "0404:{B115690A-EA02-48D5-A231-E3578D2FDF80}{B2F9C502-1742-11D4-9790-0080C882687E}"),
    ];
    for (layout, variant, expected) in cases {
        assert_eq!(regional::input_profile_for_xkb(layout, variant), Some(expected), "{layout}({variant})");
    }
    assert_eq!(regional::input_profile_for_xkb("xx", ""), None);
}

#[test]
fn every_mapped_profile_is_well_formed_and_matches_its_language() {
    let apple = [
        "us",
        "abc",
        "british",
        "australian",
        "canadian",
        "irish",
        "canadianfrenchcsa",
        "german",
        "swissgerman",
        "austrian",
        "french",
        "belgian",
        "swissfrench",
        "ukrainian",
        "russian",
        "polishpro",
        "spanish",
        "latinamerican",
        "italian",
        "portuguese",
        "brazilian",
        "czech",
        "turkishqwerty",
        "swedish",
        "norwegian",
        "danish",
        "finnish",
        "dutch",
        "hungarian",
        "greek",
        "belarusian",
        "kazakh",
        "romanian",
        "slovak",
        "bulgarian",
        "lithuanian",
        "latvian",
        "estonian",
        "croatian",
        "slovenian",
        "serbian",
        "serbianlatin",
        "hebrew",
        "arabic",
        "icelandic",
        "vietnamese",
        "thai",
        "georgianqwerty",
        "armenianhmqwerty",
    ];
    for name in apple {
        let p = regional::input_profile_for_apple_layout(name).unwrap_or_else(|| panic!("{name}"));
        assert!(regional::is_input_profile(p), "{name}: {p}");
    }
    let xkb = [
        "us", "gb", "ie", "de", "at", "ch", "fr", "be", "ca", "ua", "ru", "by", "pl", "es", "latam", "it", "pt", "br",
        "cz", "sk", "tr", "jp", "kr", "cn", "tw", "se", "no", "dk", "fi", "nl", "hu", "gr", "kz", "ro", "bg", "lt",
        "lv", "ee", "hr", "si", "rs", "il", "is", "vn", "th", "ge", "am", "ara",
    ];
    for layout in xkb {
        let p = regional::input_profile_for_xkb(layout, "").unwrap_or_else(|| panic!("{layout}"));
        assert!(regional::is_input_profile(p), "{layout}: {p}");
    }
    for (tag, lcid) in [("uk-UA", 0x0422u16), ("en-US", 0x0409), ("ja-JP", 0x0411), ("es-ES", 0x0C0A)] {
        let p = regional::default_input_profile(tag).unwrap();
        assert_eq!(u16::from_str_radix(&p[..4], 16).unwrap(), lcid, "{tag}");
        assert_eq!(regional::windows_locale_lcid(tag), Some(lcid));
    }
}

#[test]
fn every_language_has_a_default_locale_of_the_same_language() {
    let mut languages = BTreeSet::new();
    for tag in regional::windows_locales() {
        languages.insert(tag.split('-').next().unwrap().to_ascii_lowercase());
    }
    assert!(languages.len() > 100);
    let mut with_keyboard = 0;
    for lang in &languages {
        let d = regional::language_default_locale(lang).unwrap_or_else(|| panic!("{lang}"));
        assert!(d.to_ascii_lowercase().starts_with(&format!("{lang}-")), "{lang} -> {d}");
        assert!(regional::default_input_profile(d).is_none_or(regional::is_input_profile), "{lang} -> {d}");
        if regional::default_input_profile(d).is_some() {
            with_keyboard += 1;
        }
    }
    assert!(with_keyboard + 6 >= languages.len(), "{with_keyboard} of {}", languages.len());
    assert_eq!(regional::language_default_locale("en"), Some("en-US"));
    assert_eq!(regional::language_default_locale("de"), Some("de-DE"));
    assert_eq!(regional::language_default_locale("uk"), Some("uk-UA"));
    assert_eq!(regional::language_default_locale("hr"), Some("hr-HR"));
}

#[test]
fn input_profile_syntax() {
    for ok in [
        "0409:00000409",
        "0422:00020422",
        "0411:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76}",
        "0c0a:0000040a",
    ] {
        assert!(regional::is_input_profile(ok), "{ok}");
    }
    for bad in [
        "",
        "0409",
        "0409:",
        "0000:00000409",
        "0409:00000000",
        "0409:0000409",
        "0409:000004090",
        "040G:00000409",
        "0409:{03B5835F-F03C-411B-9CE2-AA23E1171E36}",
        "0409:{03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC7}}",
        "0409:00000409;",
        " 0409:00000409",
        "0409:{03B5835F-F03C-411B-9CE2-AA23E1171E3Ж}{A76C93D9-5523-4E90-AAFA-4DB112F9AC76",
        "0409:Ж03B5835F-F03C-411B-9CE2-AA23E1171E36}{A76C93D9-5523-4E90-AAFA-4DB112F9AC7}",
    ] {
        assert!(!regional::is_input_profile(bad), "{bad}");
    }
}

#[test]
fn time_zones_come_from_cldr() {
    let cases = [
        ("Europe/Kiev", "FLE Standard Time"),
        ("Europe/Kyiv", "FLE Standard Time"),
        ("America/Los_Angeles", "Pacific Standard Time"),
        ("America/New_York", "Eastern Standard Time"),
        ("Europe/Berlin", "W. Europe Standard Time"),
        ("Europe/London", "GMT Standard Time"),
        ("Asia/Tokyo", "Tokyo Standard Time"),
        ("Asia/Kolkata", "India Standard Time"),
        ("Asia/Calcutta", "India Standard Time"),
        ("Etc/UTC", "UTC"),
        ("UTC", "UTC"),
        (":Europe/Warsaw", "Central European Standard Time"),
    ];
    for (iana, win) in cases {
        assert_eq!(regional::windows_time_zone_for_iana(iana), Some(win), "{iana}");
    }
    assert_eq!(regional::windows_time_zone_for_iana("Mars/Olympus_Mons"), None);
    assert!(regional::windows_time_zones().len() > 130);
    for z in regional::windows_time_zones() {
        assert_eq!(regional::windows_time_zone(z), Some(*z));
        assert!(!z.contains(['<', '>', '&', '"']));
    }
    assert_eq!(regional::windows_time_zone("pacific standard time"), Some("Pacific Standard Time"));
}

#[test]
fn localtime_symlink_targets() {
    let cases = [
        ("/var/db/timezone/zoneinfo/Europe/Kiev", Some("Europe/Kiev")),
        ("/usr/share/zoneinfo/America/New_York", Some("America/New_York")),
        ("../usr/share/zoneinfo/Etc/UTC", Some("Etc/UTC")),
        ("/usr/share/zoneinfo/posix/Europe/Berlin", Some("Europe/Berlin")),
        ("/usr/share/zoneinfo/America/Argentina/Buenos_Aires", Some("America/Argentina/Buenos_Aires")),
        ("/usr/share/zoneinfo/../../etc/passwd", None),
        ("/usr/share/zoneinfo/", None),
        ("/etc/localtime.local", None),
        ("/usr/share/zoneinfo/Europe/Kiev\n", None),
    ];
    for (target, expected) in cases {
        assert_eq!(regional::iana_from_localtime_target(target).as_deref(), expected, "{target:?}");
    }
}

#[test]
fn linux_sources() {
    let status = "   System Locale: LANG=uk_UA.UTF-8\n                  LC_TIME=en_GB.UTF-8\n       VC Keymap: us\n      X11 Layout: us,ua,ru\n       X11 Model: pc105\n     X11 Variant: ,,phonetic\n     X11 Options: grp:alt_shift_toggle\n";
    let (locale, layouts) = regional::parse_localectl_status(status);
    assert_eq!(locale.as_deref(), Some("uk_UA.UTF-8"));
    assert_eq!(
        layouts,
        vec![
            ("us".to_string(), String::new()),
            ("ua".to_string(), String::new()),
            ("ru".to_string(), "phonetic".to_string())
        ]
    );
    let keyboard =
        "XKBMODEL=\"pc105\"\nXKBLAYOUT=\"de,us\"\nXKBVARIANT=\"nodeadkeys,\"\nXKBOPTIONS=\"\"\nBACKSPACE=\"guess\"\n";
    assert_eq!(
        regional::parse_default_keyboard(keyboard),
        vec![("de".to_string(), "nodeadkeys".to_string()), ("us".to_string(), String::new())]
    );
    let facts = LinuxFacts { locale: locale.clone(), xkb_layouts: layouts, time_zone: Some("Europe/Kyiv".to_string()) };
    let r = regional::regional_from_linux_facts(&facts).unwrap();
    assert_eq!(r.user_locale, "uk-UA");
    assert_eq!(r.input_locale, "0409:00000409;0422:00020422;0419:00020419");
    assert_eq!(r.time_zone, "FLE Standard Time");
    assert!(r.source.contains("uk_UA"), "{}", r.source);
    assert_eq!(regional::checked(&r).unwrap(), r);
    for raw in ["C", "POSIX", "C.UTF-8", ""] {
        let f = LinuxFacts { locale: Some(raw.to_string()), ..Default::default() };
        assert!(regional::regional_from_linux_facts(&f).is_none(), "{raw}");
    }
    let f = LinuxFacts { locale: Some("de_AT.UTF-8@euro".to_string()), ..Default::default() };
    let r = regional::regional_from_linux_facts(&f).unwrap();
    assert_eq!((r.user_locale.as_str(), r.input_locale.as_str()), ("de-AT", "0C07:00000407"));
    assert_eq!(regional::locale_from_posix("pt_BR.UTF-8"), Some("pt-BR"));
    assert_eq!(regional::locale_from_posix("sr_RS@latin"), Some("sr-Latn-RS"));
    assert_eq!(regional::locale_from_posix("sr_RS"), Some("sr-Cyrl-RS"));
    assert_eq!(regional::locale_from_posix("uz_UZ"), Some("uz-Latn-UZ"));
    assert_eq!(regional::locale_from_posix("uz_UZ.UTF-8@cyrillic"), Some("uz-Cyrl-UZ"));
    assert_eq!(regional::locale_from_posix("C.UTF-8"), None);
}

#[test]
fn this_users_settings_print_and_validate() {
    let r = regional::regional_from_this_user();
    eprintln!("regional_from_this_user() = {r:#?}");
    if cfg!(target_os = "macos") {
        let r = r.expect("macOS always has a locale");
        let checked = regional::checked(&r).unwrap();
        assert_eq!(checked, r);
        let o = WindowsSetupOptions { regional: Some(r), ..Default::default() };
        let xml = autounattend_xml(&o, WinArch::X64, "en-US").unwrap().unwrap();
        validate(&xml, WinArch::X64).unwrap_or_else(|e| panic!("{}", e.join("\n")));
        let file = out_dir("unattend-docs").join("this-user-region-amd64.xml");
        std::fs::File::create(&file).unwrap().write_all(xml.as_bytes()).unwrap();
        xmllint(&["--noout"], &file).unwrap();
    }
}

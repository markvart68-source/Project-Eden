//! Project Eden APK patcher – CLI nad sdílenou knihovnou
//! `project_eden_apk_patcher` (stejný kód používá admin
//! dashboard serveru).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use project_eden_apk_patcher::{
    PatchLimits, PatchRequest, Report, SigningKey, VERSION, default_output,
    ensure_signing_keystore, inspect_apk_file, normalize_urls, patch_and_sign_apk_bytes,
    patch_apk_file,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Options {
    input: PathBuf,
    server: String,
    dlc: String,
    output: PathBuf,
    dry_run: bool,
    allow_unknown_native: bool,
    sign: bool,
    apksigner: Option<PathBuf>,
    zipalign: Option<PathBuf>,
    keystore: Option<PathBuf>,
    key_alias: Option<String>,
}

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Chyba / Error: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(args: Vec<String>) -> Result<(), String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{}", help_cs());
        print!("\n{}", help_en());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help-en") {
        print!("{}", help_en());
        return Ok(());
    }
    if args.iter().any(|a| a == "--help-cs") {
        print!("{}", help_cs());
        return Ok(());
    }
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("project-eden-apk-patcher {VERSION}");
        return Ok(());
    }
    let options = parse_args(&args)?;
    if options.apksigner.is_some() || options.zipalign.is_some() {
        eprintln!(
            "Varování / Warning: --apksigner/--zipalign už nejsou potřeba, \
             podpis i zarovnání dělá patcher sám / signing and alignment are built in"
        );
    }
    let request = PatchRequest {
        server: options.server.clone(),
        dlc: options.dlc.clone(),
        allow_unknown_native: options.allow_unknown_native,
    };
    let limits = PatchLimits::default();
    let mut sign_info: Option<String> = None;
    let report = if options.dry_run {
        inspect_apk_file(&options.input, &request, &limits)?
    } else if options.sign {
        let (key, info) = load_or_create_key(&options)?;
        let input = std::fs::read(&options.input)
            .map_err(|err| format!("nelze přečíst {}: {err}", options.input.display()))?;
        let (patched, report) = patch_and_sign_apk_bytes(&input, &request, &limits, &key)?;
        std::fs::write(&options.output, patched)
            .map_err(|err| format!("nelze vytvořit {}: {err}", options.output.display()))?;
        sign_info = Some(info);
        report
    } else {
        patch_apk_file(&options.input, &options.output, &request, &limits)?
    };
    print_report(&options, &report, sign_info.as_deref());
    Ok(())
}

/// Klíč pro --sign: existující keystore s heslem z prostředí,
/// nebo automatický keystore, který se při prvním použití
/// vygeneruje a uloží pro další verze.
fn load_or_create_key(options: &Options) -> Result<(SigningKey, String), String> {
    if let Some(keystore) = &options.keystore {
        if keystore.is_file() {
            if let Ok(password) = std::env::var("PROJECT_EDEN_KS_PASS") {
                let data = std::fs::read(keystore)
                    .map_err(|err| format!("nelze přečíst {}: {err}", keystore.display()))?;
                let key = SigningKey::from_pkcs12(&data, &password, options.key_alias.as_deref())?;
                return Ok((key, format!("podepsáno klíčem z {}", keystore.display())));
            }
            // Bez hesla v prostředí zkusíme automatický režim
            // (heslo v sousedním .password souboru).
            let (key, info) = ensure_signing_keystore(keystore)?;
            return Ok((key, describe_keystore(&info)));
        }
        let (key, info) = ensure_signing_keystore(keystore)?;
        return Ok((key, describe_keystore(&info)));
    }
    let default_keystore = PathBuf::from("project-eden-signing.keystore");
    let (key, info) = ensure_signing_keystore(&default_keystore)?;
    Ok((key, describe_keystore(&info)))
}

fn describe_keystore(info: &project_eden_apk_patcher::EnsuredKeystore) -> String {
    if info.created {
        format!(
            "podepsáno nově vygenerovaným klíčem; keystore {} a heslo {} si zálohuj,              bez nich nepůjdou aktualizace instalovat přes tuto verzi",
            info.keystore_path.display(),
            info.password_path.display()
        )
    } else {
        format!(
            "podepsáno uloženým klíčem z {}",
            info.keystore_path.display()
        )
    }
}

fn help_cs() -> String {
    format!(
        "project-eden-apk-patcher {VERSION} – přesměruje Tapped Out APK na Project Eden server\n\
         \n\
         Použití:\n\
         \x20 project-eden-apk-patcher <vstup.apk> --server <URL> [volby]\n\
         \n\
         Volby:\n\
         \x20 --server <URL>          adresa Project Eden serveru, např. http://192.168.1.42:4242\n\
         \x20 --dlc <URL>             adresa DLC (výchozí <server>/dlc/)\n\
         \x20 --output <soubor>       výstupní APK (výchozí <vstup>-patched.apk)\n\
         \x20 --dry-run, --check      jen zkontrolovat a vypsat report, nic nezapisovat\n\
         \x20 --allow-unknown-native  pokračovat i při neznámé verzi libscorpio.so\n\
         \x20                         (DLC adresa v nativním kódu se pak nepřepíše)\n\
         \x20 --sign                  podepsat přímo v patcheru (v1+v2+v3),\n\
         \x20                         bez Android SDK a externích nástrojů\n\
         \x20 --keystore <soubor>     vlastní PKCS12 keystore (heslo přes\n\
         \x20                         proměnnou PROJECT_EDEN_KS_PASS); bez něj\n\
         \x20                         se použije project-eden-signing.keystore,\n\
         \x20                         při prvním použití vygenerovaný i s heslem\n\
         \x20                         v project-eden-signing.password\n\
         \x20 --key-alias <alias>     alias klíče v keystore\n\
         \x20 --help, --help-cs, --help-en, --version\n\
         \n\
         Vstupní APK se nikdy nepřepisuje. Bez --sign je výstup nepodepsaný\n\
         a Android ho nenainstaluje. Keystore a soubor s heslem si zálohuj,\n\
         další verze musí být podepsané stejným klíčem.\n"
    )
}

fn help_en() -> String {
    format!(
        "project-eden-apk-patcher {VERSION} – point a Tapped Out APK at a Project Eden server\n\
         \n\
         Usage:\n\
         \x20 project-eden-apk-patcher <input.apk> --server <URL> [options]\n\
         \n\
         Options:\n\
         \x20 --server <URL>          Project Eden server URL, e.g. http://192.168.1.42:4242\n\
         \x20 --dlc <URL>             DLC URL (default <server>/dlc/)\n\
         \x20 --output <file>         output APK (default <input>-patched.apk)\n\
         \x20 --dry-run, --check      only check and print the report, write nothing\n\
         \x20 --allow-unknown-native  continue with an unknown libscorpio.so version\n\
         \x20                         (the native DLC URL is then left unchanged)\n\
         \x20 --sign                  sign inside the patcher (v1+v2+v3),\n\
         \x20                         no Android SDK or external tools needed\n\
         \x20 --keystore <file>       your PKCS12 keystore (password via the\n\
         \x20                         PROJECT_EDEN_KS_PASS environment variable);\n\
         \x20                         without it project-eden-signing.keystore\n\
         \x20                         is used and generated on first use with\n\
         \x20                         its password in project-eden-signing.password\n\
         \x20 --key-alias <alias>     key alias in the keystore\n\
         \x20 --help, --help-cs, --help-en, --version\n\
         \n\
         The input APK is never overwritten. Without --sign the output is\n\
         unsigned and Android will not install it. Back up the keystore\n\
         and password file; later versions must use the same key.\n"
    )
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut input: Option<PathBuf> = None;
    let mut server: Option<String> = None;
    let mut dlc: Option<String> = None;
    let mut output: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut allow_unknown_native = false;
    let mut sign = false;
    let mut apksigner: Option<PathBuf> = None;
    let mut zipalign: Option<PathBuf> = None;
    let mut keystore: Option<PathBuf> = None;
    let mut key_alias: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let mut take_value = |name: &str| -> Result<String, String> {
            i += 1;
            args.get(i).cloned().ok_or_else(|| {
                format!("volba {name} potřebuje hodnotu / option {name} needs a value")
            })
        };
        match arg.as_str() {
            "--server" => server = Some(take_value("--server")?),
            "--dlc" => dlc = Some(take_value("--dlc")?),
            "--output" | "-o" => output = Some(PathBuf::from(take_value("--output")?)),
            "--dry-run" | "--check" => dry_run = true,
            "--allow-unknown-native" => allow_unknown_native = true,
            "--sign" => sign = true,
            "--apksigner" => apksigner = Some(PathBuf::from(take_value("--apksigner")?)),
            "--zipalign" => zipalign = Some(PathBuf::from(take_value("--zipalign")?)),
            "--keystore" => keystore = Some(PathBuf::from(take_value("--keystore")?)),
            "--key-alias" => key_alias = Some(take_value("--key-alias")?),
            other if other.starts_with('-') => {
                return Err(format!(
                    "neznámá volba {other} (viz --help) / unknown option {other} (see --help)"
                ));
            }
            other => {
                if input.is_some() {
                    return Err(format!(
                        "neočekávaný argument {other} / unexpected argument {other}"
                    ));
                }
                input = Some(PathBuf::from(other));
            }
        }
        i += 1;
    }

    let input = input.ok_or("chybí vstupní APK (viz --help) / missing input APK (see --help)")?;
    let server =
        server.ok_or("chybí --server <URL> (viz --help) / missing --server <URL> (see --help)")?;
    let (server, dlc) = normalize_urls(&server, dlc.as_deref())?;
    let output = output.unwrap_or_else(|| default_output(&input));
    Ok(Options {
        input,
        server,
        dlc,
        output,
        dry_run,
        allow_unknown_native,
        sign,
        apksigner,
        zipalign,
        keystore,
        key_alias,
    })
}

fn print_report(options: &Options, report: &Report, sign_info: Option<&str>) {
    let output = options.output.clone();
    println!("Vstup / Input:   {}", options.input.display());
    println!("Server:          {}", options.server);
    println!("DLC:             {}", options.dlc);
    println!(
        "Položek v APK / Entries: {}, změněno / changed: {}",
        report.entries_total,
        report.entries_changed.len()
    );
    for (name, count) in &report.entries_changed {
        println!("  - {name} ({count}×)");
    }
    println!("Náhrad adres / URL replacements: {}", report.replacements);
    if report.native_patched.is_empty() {
        println!("Nativní patch / Native patch: ne / no");
    } else {
        println!(
            "Nativní patch / Native patch: {}",
            report.native_patched.join(", ")
        );
    }
    if report.dex_fixed > 0 {
        println!(
            "Opravených dex hlaviček / Dex headers fixed: {}",
            report.dex_fixed
        );
    }
    if report.signatures_removed > 0 {
        println!(
            "Odstraněných podpisových souborů / Signature files removed: {}",
            report.signatures_removed
        );
    }
    for warning in &report.warnings {
        println!("Varování / Warning: {warning}");
    }
    if options.dry_run {
        println!("Dry-run: nic se nezapsalo / nothing was written.");
    } else if options.sign {
        println!(
            "Výstup / Output: {} (podepsáno / signed{})",
            output.display(),
            sign_info
                .map(|info| format!("; {info}"))
                .unwrap_or_default()
        );
    } else {
        println!(
            "Výstup / Output: {} (NEPODEPSÁNO – použij --sign, podpis je přímo \
             v patcheru / UNSIGNED – use --sign, signing is built in)",
            output.display()
        );
    }
}

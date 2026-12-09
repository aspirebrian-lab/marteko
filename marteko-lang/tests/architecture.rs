const CLEAN: &str = r#"architecture Clean
project Domain at "domain" as domain
project Application at "application" as application
project Infrastructure at "infrastructure" as infrastructure
project Presentation at "presentation" as presentation
project Startup at "startup" as startup
reference Startup to Application
reference Application to Domain
export Application total
export Domain Price
"#;

const DOMAIN: &str = "type Price\n    Number cents\n";
const APPLICATION: &str = "function total\nreturns: Number\n    Price price = new Price with cents 3\n    return cents of price\n";

const LAYERED: &str = r#"architecture Layered
project Web at "startup" as presentation
project Billing at "application" as business
project Records at "domain" as data
reference Web to Billing
reference Billing to Records
export Billing total
export Records Price
"#;

const MODULAR: &str = r#"architecture Modular
project Web at "startup"
project Billing at "application"
project Records at "domain"
reference Web to Billing
reference Billing to Records
export Billing total
export Records Price
"#;

fn app(manifest: &str, start: &str, application: &str) -> Vec<(String, String)> {
    [
        ("startup/app.mko", start),
        ("architecture.mko", manifest),
        ("domain/price.mko", DOMAIN),
        ("application/total.mko", application),
    ]
    .map(|(name, source)| (name.into(), source.into()))
    .into()
}

fn fails(files: Vec<(String, String)>, file: &str, message: &str) {
    let error = marteko_lang::compile_files(&files).unwrap_err();
    assert_eq!(error.file.as_deref(), Some(file), "{error:?}");
    assert!(error.message.contains(message), "{error:?}");
    assert_eq!(marteko_lang::analysis::analyze(files).error, Some(error));
}

#[test]
fn clean_projects_can_call_exports_and_keep_local_names() {
    let files = app(CLEAN, "Number price = total\nprint price\n", APPLICATION);
    marteko_lang::compile_files(&files).unwrap();
    assert!(marteko_lang::analysis::analyze(files).error.is_none());
}

#[test]
fn references_are_direct_and_do_not_export_everything() {
    fails(
        app(CLEAN, "print new Price with cents 3\n", APPLICATION),
        "startup/app.mko",
        "Startup needs a direct reference to Domain",
    );
    fails(
        app(
            &CLEAN.replace("export Domain Price\n", ""),
            "print total\n",
            APPLICATION,
        ),
        "application/total.mko",
        "Domain does not export `Price`",
    );
}

#[test]
fn return_types_cannot_bypass_a_missing_reference() {
    let application = "function total\nreturns: Price\n    return new Price with cents 3\n";
    fails(
        app(CLEAN, "print cents of total\n", application),
        "startup/app.mko",
        "Startup needs a direct reference to Domain",
    );
}

#[test]
fn custom_rules_control_edges_and_never_create_references() {
    fails(
        app(
            &format!("{CLEAN}reference Domain to Infrastructure\n"),
            "print total\n",
            APPLICATION,
        ),
        "architecture.mko",
        "the Clean preset blocks Domain",
    );
    fails(
        app(
            &format!("{CLEAN}rules\n    forbid Application to reference Domain\n"),
            "print total\n",
            APPLICATION,
        ),
        "architecture.mko",
        "a forbid rule blocks Application",
    );
    let allowed = format!(
        "{CLEAN}reference Domain to Infrastructure\nrules\n    allow Domain to reference Infrastructure\n"
    );
    marteko_lang::compile_files(&app(&allowed, "print total\n", APPLICATION)).unwrap();
    let no_reference = CLEAN.replace("reference Application to Domain\n", "");
    fails(
        app(
            &format!("{no_reference}rules\n    allow Application to reference Domain\n"),
            "print total\n",
            APPLICATION,
        ),
        "application/total.mko",
        "Application needs a direct reference",
    );
    fails(
        app(
            &format!(
                "{CLEAN}rules\n    allow Application to reference Domain\n    forbid Application to reference Domain\n"
            ),
            "print total\n",
            APPLICATION,
        ),
        "architecture.mko",
        "rule for this project pair already exists",
    );
}

#[test]
fn cycles_and_unowned_files_fail() {
    fails(
        app(
            &format!(
                "{CLEAN}reference Domain to Application\nrules\n    allow Domain to reference Application\n"
            ),
            "print total\n",
            APPLICATION,
        ),
        "architecture.mko",
        "creates a project cycle",
    );
    let mut files = app(CLEAN, "print total\n", APPLICATION);
    files.push(("other.mko".into(), "type Other\n    Number value\n".into()));
    fails(files, "other.mko", "outside every declared project");
}

#[test]
fn startup_wires_an_infrastructure_service_through_a_domain_contract() {
    let manifest = format!(
        "{CLEAN}reference Startup to Domain\nreference Startup to Infrastructure\nreference Infrastructure to Domain\nreference Presentation to Domain\nexport Domain Store\nexport Infrastructure ListStore\n"
    );
    let startup = "server Shop\none for everyone: ListStore as Store\n";
    let mut files = app(&manifest, startup, APPLICATION);
    files.extend(
        [
            ("domain/store.mko", "contract Store\nfunction size\nreturns: Number\n"),
            ("infrastructure/store.mko", "class ListStore\nacts as: Store\nfunction size\nreturns: Number\n    return 3\n"),
            ("presentation/answer.mko", "answer load \"/size\"\nuses: Store store\nreturns: Number\n    return in store size\n"),
        ].map(|(name, source)| (name.into(), source.into())),
    );
    marteko_lang::compile_files(&files).unwrap();
    files[1].1 = manifest.replace("reference Presentation to Domain\n", "");
    fails(
        files,
        "presentation/answer.mko",
        "Presentation needs a direct reference to Domain",
    );
}

#[test]
fn layered_references_follow_the_layers_unless_overridden() {
    marteko_lang::compile_files(&app(LAYERED, "print total\n", APPLICATION)).unwrap();
    for (from, to) in [
        ("Web", "Records"),
        ("Records", "Billing"),
        ("Billing", "Web"),
    ] {
        fails(
            app(
                &format!("{LAYERED}reference {from} to {to}\n"),
                "print total\n",
                APPLICATION,
            ),
            "architecture.mko",
            &format!("the Layered preset blocks {from} from referencing {to}"),
        );
    }
    let direct = "Price price = new Price with cents 3\nprint cents of price\n";
    let exception = format!("{LAYERED}rules\n    allow Web to reference Records\n");
    fails(
        app(&exception, direct, APPLICATION),
        "startup/app.mko",
        "Web needs a direct reference",
    );
    let explicit = format!("{exception}reference Web to Records\n");
    marteko_lang::compile_files(&app(&explicit, direct, APPLICATION)).unwrap();
}

#[test]
fn modular_references_are_explicit_and_acyclic() {
    marteko_lang::compile_files(&app(MODULAR, "print total\n", APPLICATION)).unwrap();
    for (removed, message) in [
        (
            "reference Web to Billing\n",
            "Web needs a direct reference to Billing",
        ),
        ("export Billing total\n", "Billing does not export `total`"),
    ] {
        fails(
            app(&MODULAR.replace(removed, ""), "print total\n", APPLICATION),
            "startup/app.mko",
            message,
        );
    }
    for (extra, message) in [
        ("reference Records to Web\n", "creates a project cycle"),
        (
            "rules\n    forbid Web to reference Billing\n",
            "a forbid rule blocks Web",
        ),
    ] {
        fails(
            app(&format!("{MODULAR}{extra}"), "print total\n", APPLICATION),
            "architecture.mko",
            message,
        );
    }
}

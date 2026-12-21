use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

fn beranda(data: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_beranda"));
    for (name, _) in std::env::vars().filter(|(name, _)| name.starts_with("BERANDA_")) {
        cmd.env_remove(name);
    }
    cmd.env("BERANDA_DATA", data);
    cmd
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("beranda-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn settings_that_only_make_sense_together_are_refused_at_start() {
    let dir = scratch("env");
    let s3 = [("BERANDA_S3_ENDPOINT", "https://storage.example.com")];
    let keys = [s3[0], ("BERANDA_S3_ACCESS_KEY", "a"), ("BERANDA_S3_SECRET_KEY", "b")];
    let cases: Vec<(Vec<(&str, &str)>, &str)> = vec![
        (vec![("BERANDA_ADDR", "nowhere")], "invalid socket address"),
        (vec![("BERANDA_MAX_UPLOAD_MB", "lots")], "invalid digit"),
        (vec![("BERANDA_NOTIFY_URL", "ftp://example.com/hook")], "BERANDA_NOTIFY_URL must start with"),
        (vec![("BERANDA_SMTP_URL", "smtps://mail.example.com")], "BERANDA_SMTP_URL and BERANDA_MAIL_FROM together"),
        (vec![("BERANDA_TURNSTILE_SITE_KEY", "site")], "BERANDA_TURNSTILE_SITE_KEY and BERANDA_TURNSTILE_SECRET together"),
        (vec![("BERANDA_OPS_TOKEN", "too-short")], "BERANDA_OPS_TOKEN must be at least 32 characters"),
        (vec![("BERANDA_S3_ENDPOINT", "storage.example.com")], "BERANDA_S3_ENDPOINT must start with"),
        (s3.to_vec(), "needs BERANDA_S3_ACCESS_KEY"),
        ([&keys[..], &[("BERANDA_MEDIA_BUCKET", "photos")]].concat(), "BERANDA_MEDIA_BUCKET and BERANDA_MEDIA_URL together"),
        (
            [&keys[..], &[("BERANDA_MEDIA_BUCKET", "photos"), ("BERANDA_MEDIA_URL", "cdn.example.com")]].concat(),
            "BERANDA_MEDIA_URL must start with",
        ),
    ];
    for (vars, expected) in cases {
        let out = beranda(&dir).envs(vars.iter().copied()).arg("healthcheck").output().unwrap();
        assert!(!out.status.success(), "{vars:?} should not start");
        assert!(said(&out).contains(expected), "{vars:?} said: {}", said(&out));
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn commands_explain_themselves_when_used_wrongly() {
    let dir = scratch("usage");
    let run = |args: &[&str]| beranda(&dir).args(args).output().unwrap();
    let cases: [(&[&str], &str); 6] = [
        (&["serve-it"], "unknown command"),
        (&["reset-password"], "usage: beranda reset-password <username>"),
        (&["reset-password", "owner"], "no database at"),
        (&["backup"], "usage: beranda backup <folder> [--keep N]"),
        (&["backup", "out", "--keep", "many"], "--keep takes a number"),
        (&["backup", "out"], "no database at"),
    ];
    for (args, expected) in cases {
        let out = run(args);
        assert!(!out.status.success(), "{args:?}");
        assert!(said(&out).contains(expected), "{args:?} said: {}", said(&out));
    }

    // A full set of settings is accepted; with nothing listening the check itself then fails.
    let full = [
        ("BERANDA_ADDR", format!("0.0.0.0:{}", free_port())),
        ("BERANDA_NOTIFY_URL", "https://example.com/hook".into()),
        ("BERANDA_SMTP_URL", "smtps://mail.example.com".into()),
        ("BERANDA_MAIL_FROM", "site@example.com".into()),
        ("BERANDA_TURNSTILE_SITE_KEY", "site".into()),
        ("BERANDA_TURNSTILE_SECRET", "secret".into()),
        ("BERANDA_S3_ENDPOINT", "https://storage.example.com/".into()),
        ("BERANDA_S3_ACCESS_KEY", "a".into()),
        ("BERANDA_S3_SECRET_KEY", "b".into()),
        ("BERANDA_MEDIA_BUCKET", "photos".into()),
        ("BERANDA_MEDIA_URL", "https://cdn.example.com/".into()),
        ("BERANDA_BACKUP_BUCKET", "vault".into()),
        ("BERANDA_TRUST_PROXY", "1".into()),
        ("BERANDA_VIDEO_UPLOADS", "true".into()),
        ("BERANDA_OPS_TOKEN", "0123456789abcdef0123456789abcdef".into()),
    ];
    let out = beranda(&dir).envs(full).arg("healthcheck").output().unwrap();
    assert!(!out.status.success());
    assert!(!said(&out).contains("BERANDA_"), "the settings themselves were fine: {}", said(&out));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_server_starts_answers_and_stops_cleanly() {
    let dir = scratch("serve");
    let addr = format!("127.0.0.1:{}", free_port());
    let with_addr = |cmd: &mut Command| {
        cmd.env("BERANDA_ADDR", &addr).env("BERANDA_BASE_URL", "https://example.com/");
    };
    let mut cmd = beranda(&dir);
    with_addr(&mut cmd);
    let mut server = cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(server.stdout.take().unwrap()).lines();
    let mut printed = String::new();
    for line in lines.by_ref() {
        let line = line.unwrap();
        printed.push_str(&line);
        printed.push('\n');
        if line.contains("listening on") {
            break;
        }
    }
    assert!(printed.contains("https://example.com/admin/setup?token="), "a new site prints its setup link: {printed}");

    let run = |args: &[&str]| {
        let mut cmd = beranda(&dir);
        with_addr(&mut cmd);
        cmd.args(args).output().unwrap()
    };
    let health = run(&["healthcheck"]);
    assert!(health.status.success(), "{}", said(&health));

    let out = dir.join("copies");
    for _ in 0..2 {
        let made = run(&["backup", out.to_str().unwrap(), "--keep", "1"]);
        assert!(made.status.success() && said(&made).contains("Backup written to"), "{}", said(&made));
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    let folders: Vec<_> = std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(folders.len(), 1, "--keep 1 leaves only the newest");
    assert!(folders[0].join("beranda.db").exists() && folders[0].join("media").is_dir());

    let token = printed.split("setup?token=").nth(1).unwrap().split_whitespace().next().unwrap();
    let form = format!("token={token}&name=Site+Owner&username=owner&password=correct-horse-battery&confirm=correct-horse-battery");
    let mut stream = std::net::TcpStream::connect(&addr).unwrap();
    write!(
        stream,
        "POST /admin/setup HTTP/1.0\r\nHost: example.com\r\nOrigin: https://example.com\r\n\
         Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
        form.len()
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.0 303") || reply.starts_with("HTTP/1.1 303"), "{reply}");
    assert!(reply.contains("__Host-beranda=") && reply.contains("Secure"), "an https site sets a locked-down cookie");

    let link = run(&["reset-password", "owner"]);
    assert!(link.status.success() && said(&link).contains("https://example.com/admin/reset?token="), "{}", said(&link));

    let nobody = run(&["reset-password", "nobody"]);
    assert!(!nobody.status.success() && said(&nobody).contains("no account is called nobody"));
    let unset = run(&["migrate-media"]);
    assert!(!unset.status.success() && said(&unset).contains("BERANDA_S3_ENDPOINT"));

    assert!(Command::new("kill").args(["-TERM", &server.id().to_string()]).status().unwrap().success());
    let status = server.wait().unwrap();
    assert!(status.success(), "SIGTERM ends it without an error");
    let mut warned = String::new();
    server.stderr.take().unwrap().read_to_string(&mut warned).unwrap();
    assert!(warned.contains("BERANDA_TRUST_PROXY is off"), "an https address without a trusted proxy gets a warning");
    assert!(!run(&["healthcheck"]).status.success(), "nothing answers once it has stopped");
    let _ = std::fs::remove_dir_all(dir);
}

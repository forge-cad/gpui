use std::{os::unix::net::UnixStream, sync::mpsc, thread};

use super::*;

#[test]
fn x11_authority_lookup_keeps_the_event_loop_responsive() {
    run_scenario(
        "x11::x11_authority_lookup_keeps_the_event_loop_responsive",
        WindowingModes::HEADLESS | WindowingModes::X11,
        |cx| {
            Box::pin(async move {
                let directory = tempfile::tempdir().unwrap();
                let authority = directory.path().to_path_buf();
                let environment = GraphicalEnvironment {
                    x11_display: Some("unix/:42".into()),
                    x11_authority_file: Some(authority.clone()),
                    ..Default::default()
                };
                let foreground = thread::current().id();
                let (entered, lookup_started) = oneshot::channel();
                let (release_lookup, release) = mpsc::channel();
                crate::linux::x11::on_authority_open(authority, move || {
                    let on_foreground = thread::current().id() == foreground;
                    entered.send(on_foreground).unwrap();
                    if !on_foreground {
                        // Bound the wait so a synchronous wait on the worker fails the test.
                        release.recv_timeout(Duration::from_secs(10)).ok();
                    }
                });

                let attach = || {
                    cx.update(|app| {
                        app.request_windowing_with_x11_socket_opener(
                            environment.clone(),
                            Arc::new(|| UnixStream::pair().map(|(stream, _)| stream)),
                        )
                    })
                };
                let first = attach();
                assert!(
                    !lookup_started.await.unwrap(),
                    "the authority file was opened on the event-loop thread"
                );
                assert_eq!(cx.update(|app| app.compositor_name()), "headless");
                assert_error_contains(attach().await, "transition is already in progress");
                release_lookup.send(()).unwrap();

                assert_error_contains(
                    first.await,
                    "failed to read the selected X11 authority file",
                );
                assert_error_contains(
                    attach().await,
                    "failed to read the selected X11 authority file",
                );
                assert_eq!(cx.update(|app| app.compositor_name()), "headless");
            })
        },
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires Xvfb"]
fn open_with_system_uses_x11_authority() {
    use crate::linux::x11::xvfb::Xvfb;
    use std::{fs, os::unix::fs::PermissionsExt as _};

    const NAME: &str = "x11::open_with_system_uses_x11_authority";
    const DIRECTORY: &str = "GPUI_TEST_X11_LAUNCH_DIRECTORY";
    const CASE: &str = "GPUI_TEST_X11_AUTHORITY_CASE";
    const DISPLAY: &str = "GPUI_TEST_X11_DISPLAY_NUMBER";
    const OVERRIDE_HOSTNAME: &str = "GPUI_TEST_X11_OVERRIDE_HOSTNAME";
    const FAMILY_LOCAL: u16 = 256;
    const FAMILY_WILD: u16 = u16::MAX;
    const MODES: WindowingModes = WindowingModes::HEADLESS.union(WindowingModes::X11);

    fn launch(cx: &mut AsyncApp) -> futures::future::LocalBoxFuture<'_, ()> {
        Box::pin(async move {
            let directory = PathBuf::from(env::var_os(DIRECTORY).unwrap());
            let case = env::var(CASE).unwrap();
            let inherited_hostname = env::var("XAUTHLOCALHOSTNAME").unwrap();
            let override_hostname = env::var(OVERRIDE_HOSTNAME).unwrap();
            let override_hostname = override_hostname.as_str();
            let (authority, hostname, expected_hostname) = match case.as_str() {
                "file-only" => (
                    Some(directory.join("override")),
                    None,
                    inherited_hostname.as_str(),
                ),
                "explicit" => (
                    Some(directory.join("override")),
                    Some(override_hostname),
                    override_hostname,
                ),
                "empty" => (Some(PathBuf::new()), None, inherited_hostname.as_str()),
                "clear-hostname" => (Some(directory.join("override")), Some(""), "unset"),
                "inherited" => (None, None, inherited_hostname.as_str()),
                "hostname-only" | "hostname-only-home" => {
                    (None, Some(override_hostname), override_hostname)
                }
                case => panic!("unexpected authority case {case}"),
            };
            let expected_authority = match authority.as_deref() {
                Some(path) => path.display().to_string(),
                None if case == "hostname-only-home" => "unset".into(),
                None => directory.join("inherited").display().to_string(),
            };
            let display = env::var(DISPLAY).unwrap();
            let selector = format!("unix/:{display}");
            let environment = GraphicalEnvironment {
                x11_display: Some(selector.clone().into()),
                x11_authority_file: authority,
                x11_authority_hostname: hostname.map(Into::into),
                ..Default::default()
            };
            let attach = |environment| {
                let socket = format!("/tmp/.X11-unix/X{display}");
                cx.update(|app| {
                    app.request_windowing_with_x11_socket_opener(
                        environment,
                        Arc::new(move || UnixStream::connect(&socket)),
                    )
                })
            };
            if matches!(
                case.as_str(),
                "file-only" | "hostname-only" | "hostname-only-home"
            ) {
                let mut without_matching_hostname = environment.clone();
                without_matching_hostname.x11_authority_hostname = if case == "file-only" {
                    Some("".into())
                } else {
                    None
                };
                assert_error_contains(
                    attach(without_matching_hostname).await,
                    "XCB connection failed",
                );
            }
            let opened = (case == "hostname-only-home").then(|| {
                let (report, opened) = mpsc::channel();
                crate::linux::x11::on_authority_open(directory.join(".Xauthority"), move || {
                    report.send(thread::current().id()).unwrap();
                });
                opened
            });
            attach(environment).await.unwrap();
            if let Some(opened) = opened {
                let authority_thread = opened
                    .try_recv()
                    .expect("GPUI must open the inherited authority file");
                assert_ne!(
                    authority_thread,
                    thread::current().id(),
                    "the authority file was opened on the event-loop thread"
                );
            }

            let result = directory.join("launch-result");
            cx.update(|app| app.open_with_system(&result));
            for _ in 0..500 {
                match smol::fs::read_to_string(&result).await {
                    Ok(output) => {
                        assert_eq!(
                            output,
                            format!("{selector}\n{expected_authority}\n{expected_hostname}\n"),
                        );
                        return;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                    }
                    Err(error) => panic!("read launch result: {error}"),
                }
            }
            panic!("xdg-open did not record its environment");
        })
    }

    if env::var(SCENARIO_ENV).as_deref() == Ok(NAME) {
        run_scenario(NAME, MODES, launch);
        return;
    }

    fn write_authority(path: &Path, family: u16, hostname: &[u8], display: &[u8]) {
        let mut record = family.to_be_bytes().to_vec();
        for field in [hostname, display, b"MIT-MAGIC-COOKIE-1", &[0x61; 16]] {
            record.extend(u16::try_from(field.len()).unwrap().to_be_bytes());
            record.extend_from_slice(field);
        }
        fs::write(path, record).unwrap();
    }

    let hostname = gethostname::gethostname();
    let hostname = hostname.to_string_lossy();
    let inherited_hostname = format!("{hostname}-gpui-inherited");
    let override_hostname = format!("{hostname}-gpui-override");
    for case in [
        "file-only",
        "explicit",
        "empty",
        "clear-hostname",
        "inherited",
        "hostname-only",
        "hostname-only-home",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let authority = directory.path().join("override");
        let use_home_authority = case == "hostname-only-home";
        let inherited_authority = directory.path().join(if use_home_authority {
            ".Xauthority"
        } else {
            "inherited"
        });
        let client_authority = match case {
            "file-only" => Some((&authority, &inherited_hostname)),
            "hostname-only" | "hostname-only-home" => {
                Some((&inherited_authority, &override_hostname))
            }
            _ => None,
        };
        let (_server, display) = if let Some((path, hostname)) = client_authority {
            let server_authority = directory.path().join("server-authority");
            write_authority(&server_authority, FAMILY_WILD, b"", b"");
            let (server, display) = Xvfb::start_with_args(
                "800x600x24",
                &[
                    "-auth",
                    server_authority.to_str().unwrap(),
                    "-nolisten",
                    "tcp",
                ],
            )
            .unwrap();
            write_authority(
                path,
                FAMILY_LOCAL,
                hostname.as_bytes(),
                display.to_string().as_bytes(),
            );
            (server, display)
        } else {
            fs::write(authority, []).unwrap();
            Xvfb::start("800x600x24").unwrap()
        };
        let launcher = directory.path().join("xdg-open");
        fs::write(
            &launcher,
            "#!/bin/sh\nprintf '%s\\n' \"$DISPLAY\" \"${XAUTHORITY-unset}\" \"${XAUTHLOCALHOSTNAME-unset}\" > \"$1.tmp\"\nmv \"$1.tmp\" \"$1\"\n",
        )
        .unwrap();
        fs::set_permissions(&launcher, fs::Permissions::from_mode(0o700)).unwrap();
        let path = env::join_paths(
            [directory.path().to_owned()]
                .into_iter()
                .chain(env::split_paths(&env::var_os("PATH").unwrap())),
        )
        .unwrap();
        run_scenario_with_command(NAME, MODES, launch, |command| {
            command
                .env(DIRECTORY, directory.path())
                .env(CASE, case)
                .env(DISPLAY, display.to_string())
                .env("PATH", path)
                .env(OVERRIDE_HOSTNAME, &override_hostname)
                .env("XAUTHLOCALHOSTNAME", &inherited_hostname);
            if use_home_authority {
                command
                    .env_remove("XAUTHORITY")
                    .env("HOME", directory.path());
            } else {
                command.env("XAUTHORITY", inherited_authority);
            }
        });
    }
}

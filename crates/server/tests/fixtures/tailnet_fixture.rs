use std::path::PathBuf;

fn main() {
    let expected = PathBuf::from(std::env::var_os("GSS_FIXTURE_EXE").unwrap());
    assert_eq!(
        std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap(),
        std::fs::canonicalize(expected).unwrap()
    );
    let expected_cwd = PathBuf::from(std::env::var_os("GSS_FIXTURE_CWD").unwrap());
    assert_eq!(
        std::fs::canonicalize(std::env::current_dir().unwrap()).unwrap(),
        std::fs::canonicalize(expected_cwd).unwrap()
    );
    assert_eq!(std::env::var("TAILSCALE_BE_CLI").unwrap(), "1");
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["status", "--json", "--peers=false"] => {
            match std::env::var("GSS_FIXTURE_STATUS").as_deref() {
                Ok("exit") => std::process::exit(9),
                Ok("invalid") => println!("not json"),
                Ok("stopped") => println!(r#"{{"BackendState":"Stopped"}}"#),
                _ => println!(
                    r#"{{"BackendState":"Running","Self":{{"UserID":7,"TailscaleIPs":["100.101.1.2"]}},"User":{{"7":{{"LoginName":"fixture@example.invalid"}}}}}}"#
                ),
            }
        }
        ["whois", "--json", "100.101.1.3:1234"] => println!(
            r#"{{"Node":{{"ComputedName":"fixture"}},"UserProfile":{{"ID":7,"LoginName":"fixture@example.invalid"}}}}"#
        ),
        ["whois", "--json", "100.101.1.4:1234"] => println!(r#"{{"Node":{{}}}}"#),
        ["whois", "--json", "100.101.1.5:1234"] => std::process::exit(9),
        ["whois", "--json", "100.101.1.6:1234"] => println!("not json"),
        _ => panic!("unexpected arguments: {args:?}"),
    }
}

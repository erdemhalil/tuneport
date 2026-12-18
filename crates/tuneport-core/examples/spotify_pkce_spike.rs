use std::io::Write as _;
use std::process::ExitCode;

use tuneport_core::Error;
use tuneport_core::spotify::{
    AUTHORIZE_ENDPOINT, DEFAULT_REDIRECT_URI, LoopbackCallback, Pkce, SCOPES, TOKEN_ENDPOINT,
    TokenExchangeParams, authorization_url, exchange_authorization_code, generate_state,
    open_in_browser,
};

const USAGE: &str = "\
Tuneport M2a Spotify PKCE validate-first spike

Usage:
  cargo run -p tuneport-core --example spotify_pkce_spike -- --client-id <id> [--port <fixed-port>] [--redirect-uri <exact-uri>]

Options:
  --client-id <id>       Spotify app client id (required; not a secret)
  --port <fixed-port>    Override the port in the default loopback redirect URI (default: 8765)
  --redirect-uri <uri>   Exact registered redirect URI (default: http://127.0.0.1:8765/callback);
                         binds that loopback host/port/path and sends this exact URI
  -h, --help             Show this help
";

struct Args {
    client_id: String,
    port: Option<u16>,
    redirect_uri: Option<String>,
}

enum Cli {
    Help,
    Run(Args),
}

fn parse_cli(args: impl Iterator<Item = String>) -> Result<Cli, String> {
    let mut args = args;
    let mut client_id: Option<String> = None;
    let mut port: Option<u16> = None;
    let mut redirect_uri: Option<String> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(Cli::Help),
            "--client-id" => client_id = Some(next_value(&mut args, "--client-id")?),
            "--port" => {
                let value = next_value(&mut args, "--port")?;
                let parsed: u16 = value
                    .parse()
                    .map_err(|_| format!("--port expects a u16, got `{value}`"))?;
                if parsed == 0 {
                    return Err(
                        "--port must be non-zero (omit it to use the default port)".to_owned()
                    );
                }
                port = Some(parsed);
            }
            "--redirect-uri" => redirect_uri = Some(next_value(&mut args, "--redirect-uri")?),
            other => return Err(format!("unknown argument `{other}`")),
        }
    }

    let client_id = client_id.ok_or_else(|| "missing required --client-id".to_owned())?;
    if client_id.is_empty() {
        return Err("--client-id must not be empty".to_owned());
    }

    Ok(Cli::Run(Args {
        client_id,
        port,
        redirect_uri,
    }))
}

fn next_value(args: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("{flag} requires a value"))
}

async fn run(args: Args) -> Result<(), Error> {
    let state = generate_state()?;
    let pkce = Pkce::generate()?;

    let redirect_uri = match (args.redirect_uri.as_deref(), args.port) {
        (Some(uri), Some(port)) => {
            if let Ok(parsed) = url::Url::parse(uri)
                && parsed.port() != Some(port)
            {
                return Err(Error::InvalidRedirectUri {
                    uri: uri.to_owned(),
                    reason: format!("port in redirect URI does not match --port {port}"),
                });
            }
            uri.to_owned()
        }
        (Some(uri), None) => uri.to_owned(),
        (None, Some(port)) => format!("http://127.0.0.1:{port}/callback"),
        (None, None) => DEFAULT_REDIRECT_URI.to_owned(),
    };
    let callback = LoopbackCallback::bind_redirect_uri(&redirect_uri, state.clone()).await?;
    let redirect_uri = callback.redirect_uri().to_owned();
    let authorize_url = authorization_url(&args.client_id, &redirect_uri, &state, pkce.challenge());

    println!("=== Tuneport M2a Spotify PKCE validate-first spike ===");
    println!("client_id: {}", args.client_id);
    println!("redirect_uri: {redirect_uri}");
    println!("scopes: {}", SCOPES.join(" "));
    println!("authorize_endpoint: {AUTHORIZE_ENDPOINT}");
    println!("authorize_url: {authorize_url}");
    println!("code_challenge_method: S256");
    println!("code_challenge: {}", pkce.challenge());
    println!("state_len: {}", state.len());
    println!("verifier_len: {}", pkce.verifier().len());
    println!("opening system browser...");
    let _ = std::io::stdout().flush();

    open_in_browser(&authorize_url)?;

    println!("waiting for loopback callback at {redirect_uri} ...");
    let _ = std::io::stdout().flush();

    let code = callback.wait_for_code().await?;
    println!(
        "callback: state validated, authorization code received (len={})",
        code.len()
    );

    println!("--- token request ---");
    println!("method: POST");
    println!("token_endpoint: {TOKEN_ENDPOINT}");
    println!("content_type: application/x-www-form-urlencoded");
    println!("authorization: none (no client_secret, no Basic auth)");
    println!(
        "fields: grant_type=authorization_code, code=<redacted; len={}>, redirect_uri={redirect_uri}, client_id={}, code_verifier=<redacted; len={}>",
        code.len(),
        args.client_id,
        pkce.verifier().len()
    );
    let _ = std::io::stdout().flush();

    let http = reqwest::Client::new();
    let params = TokenExchangeParams {
        client_id: &args.client_id,
        code: &code,
        redirect_uri: &redirect_uri,
        code_verifier: pkce.verifier(),
    };
    let outcome = exchange_authorization_code(&http, TOKEN_ENDPOINT, &params).await?;

    println!("--- token response ---");
    println!("http_status: {}", outcome.http_status);
    println!("token: {:?}", outcome.token);
    println!(
        "PKCE_VALIDATE_FIRST: ACCEPTED (HTTP {})",
        outcome.http_status
    );
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match parse_cli(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("error: {message}");
            eprintln!();
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };

    let args = match cli {
        Cli::Help => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Cli::Run(args) => args,
    };

    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::TokenEndpoint {
            endpoint,
            status,
            oauth_error,
        }) => {
            eprintln!("PKCE_VALIDATE_FIRST: FAILED");
            eprintln!("token_endpoint: {endpoint}");
            eprintln!("http_status: {status}");
            eprintln!(
                "oauth_error: {}",
                oauth_error.as_deref().unwrap_or("(none)")
            );
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("PKCE_VALIDATE_FIRST: FAILED");
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

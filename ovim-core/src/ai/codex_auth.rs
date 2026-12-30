//! Interactive sign-in managed by the installed Codex app-server.

use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{sync::mpsc::UnboundedSender, time::timeout};

use super::codex_app_server::AppServerClient;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Copy)]
pub(crate) enum LoginMethod {
    Browser,
    DeviceCode,
}

impl LoginMethod {
    fn protocol_type(self) -> &'static str {
        match self {
            Self::Browser => "chatgpt",
            Self::DeviceCode => "chatgptDeviceCode",
        }
    }
}

pub(crate) enum AuthEvent {
    Checked(Result<bool>),
    Prompt(LoginPrompt),
    Completed(Result<()>),
}

pub(crate) struct LoginPrompt {
    pub url: String,
    pub user_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AccountRead {
    account: Option<Value>,
    requires_openai_auth: bool,
}

async fn connect() -> Result<AppServerClient> {
    let cwd = std::env::current_dir().context("Could not determine the working directory")?;
    let mut client = AppServerClient::spawn(&cwd).await?;
    timeout(REQUEST_TIMEOUT, client.initialize())
        .await
        .context("Codex app-server did not start in time")?
        .map_err(|_| {
            anyhow!("Could not initialize Codex app-server. Check your Codex installation.")
        })?;
    Ok(client)
}

async fn request(client: &mut AppServerClient, method: &str, params: Value) -> Result<Value> {
    let id = client.request_id();
    timeout(REQUEST_TIMEOUT, async {
        client
            .send(json!({"id": id, "method": method, "params": params}))
            .await?;
        client.wait_for_response(id, None).await
    })
    .await
    .with_context(|| format!("Codex did not respond to {method} in time"))?
}

async fn read_account(client: &mut AppServerClient) -> Result<AccountRead> {
    let response = request(client, "account/read", json!({"refreshToken": false}))
        .await
        .map_err(|_| anyhow!("Could not check sign-in with the installed Codex CLI."))?;
    serde_json::from_value(response["result"].clone())
        .map_err(|_| anyhow!("Codex returned an invalid account status."))
}

pub(crate) async fn check_account() -> Result<bool> {
    let mut client = connect().await?;
    let status = read_account(&mut client).await;
    client.stop().await;
    status.map(|status| status.account.is_some() || !status.requires_openai_auth)
}

pub(crate) async fn login(method: LoginMethod, events: &UnboundedSender<AuthEvent>) -> Result<()> {
    let mut client = connect().await?;
    let result = managed_login(&mut client, method, events).await;
    client.stop().await;
    result
}

async fn managed_login(
    client: &mut AppServerClient,
    method: LoginMethod,
    events: &UnboundedSender<AuthEvent>,
) -> Result<()> {
    let response = request(
        client,
        "account/login/start",
        json!({"type": method.protocol_type()}),
    )
    .await
    .map_err(|error| login_error(&error.to_string(), method))?;
    let (login_id, prompt) = parse_prompt(&response["result"], method)?;
    events
        .send(AuthEvent::Prompt(prompt))
        .map_err(|_| anyhow!("Codex sign-in was dismissed"))?;

    // The shared transport queues notifications that arrive before the start response.
    let completion = timeout(SIGN_IN_TIMEOUT, async {
        loop {
            let message = client
                .next_message()
                .await
                .map_err(|_| anyhow!("Codex stopped before sign-in finished. Try again."))?;
            if let Some(result) = login_completion(&message, login_id, method) {
                return result;
            }
        }
    })
    .await;
    match completion {
        Ok(result) => result?,
        Err(_) => {
            let _ = request(client, "account/login/cancel", json!({"loginId": login_id})).await;
            bail!("Codex sign-in timed out. Try again.");
        }
    }
    if read_account(client).await?.account.is_none() {
        bail!("Codex did not report a signed-in account. Try again.");
    }
    Ok(())
}

fn parse_prompt(result: &Value, method: LoginMethod) -> Result<(&str, LoginPrompt)> {
    if result["type"].as_str() != Some(method.protocol_type()) {
        bail!("The installed Codex CLI did not return the requested sign-in method. Update Codex and try again.");
    }
    let login_id = result["loginId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .context("Codex did not return a sign-in identifier")?;
    let (url_field, user_code) = match method {
        LoginMethod::Browser => ("authUrl", None),
        LoginMethod::DeviceCode => {
            let code = result["userCode"]
                .as_str()
                .map(str::trim)
                .filter(|code| {
                    !code.is_empty() && code.len() <= 256 && !code.chars().any(char::is_control)
                })
                .context("Codex did not return a valid device code")?;
            ("verificationUrl", Some(code.to_owned()))
        }
    };
    let url = result[url_field]
        .as_str()
        .filter(|url| {
            url::Url::parse(url)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
        })
        .context("Codex did not return a valid sign-in link")?;
    Ok((
        login_id,
        LoginPrompt {
            url: url.to_owned(),
            user_code,
        },
    ))
}

fn login_completion(message: &Value, login_id: &str, method: LoginMethod) -> Option<Result<()>> {
    let params = &message["params"];
    if message["method"].as_str() != Some("account/login/completed")
        || params["loginId"].as_str() != Some(login_id)
    {
        return None;
    }
    Some(if params["success"].as_bool() == Some(true) {
        Ok(())
    } else {
        Err(login_error(
            params["error"].as_str().unwrap_or_default(),
            method,
        ))
    })
}

fn login_error(detail: &str, method: LoginMethod) -> anyhow::Error {
    let detail = detail.to_ascii_lowercase();
    if matches!(method, LoginMethod::DeviceCode)
        && (detail.contains("device code login is not enabled")
            || detail.contains("device code request failed with status 403")
            || detail.contains("device code request failed with status 404"))
    {
        anyhow!("Enable device code sign-in for Codex in your ChatGPT security settings, then try again.")
    } else {
        anyhow!("Codex could not finish ChatGPT sign-in. Try again or run `codex login` in your terminal.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn login_keeps_an_early_completion_and_verifies_the_account() {
        use std::process::Stdio;
        use tokio::{process::Command, sync::mpsc};

        let script = r#"
            IFS= read -r request
            case "$request" in
                *'"method":"account/login/start"'*'"type":"chatgptDeviceCode"'*) ;;
                *) exit 1 ;;
            esac
            printf '%s\n' '{"method":"account/login/completed","params":{"loginId":"early","success":true}}'
            printf '%s\n' '{"id":1,"result":{"type":"chatgptDeviceCode","loginId":"early","verificationUrl":"https://example.test/device","userCode":"ABCD-EFGH"}}'
            IFS= read -r request
            case "$request" in
                *'"method":"account/read"'*'"refreshToken":false'*) ;;
                *) exit 1 ;;
            esac
            printf '%s\n' '{"id":2,"result":{"account":{"type":"chatgpt"},"requiresOpenaiAuth":true}}'
        "#;
        let child = Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut client = AppServerClient::from_child(child).unwrap();
        let (sender, mut receiver) = mpsc::unbounded_channel();

        timeout(
            Duration::from_secs(5),
            managed_login(&mut client, LoginMethod::DeviceCode, &sender),
        )
        .await
        .unwrap()
        .unwrap();

        let AuthEvent::Prompt(prompt) = receiver.try_recv().unwrap() else {
            panic!("expected the device-code prompt");
        };
        assert_eq!(prompt.user_code.as_deref(), Some("ABCD-EFGH"));
    }

    #[test]
    fn managed_login_prompts_use_the_documented_fields() {
        let browser = json!({"type": "chatgpt", "loginId": "browser", "authUrl": "https://example.test/login"});
        let (id, prompt) = parse_prompt(&browser, LoginMethod::Browser).unwrap();
        assert_eq!(id, "browser");
        assert_eq!(prompt.url, "https://example.test/login");
        assert!(prompt.user_code.is_none());

        let device = json!({
            "type": "chatgptDeviceCode", "loginId": "device",
            "verificationUrl": "https://example.test/device", "userCode": "ABCD-EFGH",
        });
        let (id, prompt) = parse_prompt(&device, LoginMethod::DeviceCode).unwrap();
        assert_eq!(id, "device");
        assert_eq!(prompt.url, "https://example.test/device");
        assert_eq!(prompt.user_code.as_deref(), Some("ABCD-EFGH"));

        assert!(parse_prompt(&device, LoginMethod::Browser).is_err());
        let mut invalid = device;
        invalid["verificationUrl"] = json!("file:///tmp/device");
        assert!(parse_prompt(&invalid, LoginMethod::DeviceCode).is_err());
    }

    #[test]
    fn completion_matches_the_active_login_id() {
        let mut completion = json!({
            "method": "account/login/completed",
            "params": {"loginId": "previous", "success": true, "error": null},
        });
        assert!(login_completion(&completion, "current", LoginMethod::Browser).is_none());
        completion["params"]["loginId"] = json!("current");
        assert!(
            login_completion(&completion, "current", LoginMethod::Browser)
                .unwrap()
                .is_ok()
        );
        completion["params"]["success"] = json!(false);
        assert!(
            login_completion(&completion, "current", LoginMethod::Browser)
                .unwrap()
                .is_err()
        );
    }
}

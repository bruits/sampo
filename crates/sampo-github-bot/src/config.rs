use crate::error::{BotError, Result};
use crate::github_app::GitHubApp;
use crate::webhook::{Account, Webhook};
use sampo_core::ForgeKind;
use sampo_core::forge::check_instance;

const GITHUB_VARIABLES: [&str; 3] = ["WEBHOOK_SECRET", "GITHUB_APP_ID", "GITHUB_PRIVATE_KEY"];

/// The forges a bot account serves, with their variables: the address of the instance, the access
/// token of the account, and the secret of the webhook.
const INSTANCES: [(ForgeKind, [&str; 3]); 3] = [
    (
        ForgeKind::Forgejo,
        ["FORGEJO_URL", "FORGEJO_TOKEN", "FORGEJO_WEBHOOK_SECRET"],
    ),
    (
        ForgeKind::Gitea,
        ["GITEA_URL", "GITEA_TOKEN", "GITEA_WEBHOOK_SECRET"],
    ),
    (
        ForgeKind::GitLab,
        ["GITLAB_URL", "GITLAB_TOKEN", "GITLAB_WEBHOOK_SECRET"],
    ),
];

type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// One webhook for each forge whose variables `env` has. No error repeats a value, which may be a
/// secret set under the wrong name.
pub fn webhooks(env: Env) -> Result<Vec<Webhook>> {
    let mut webhooks = Vec::new();

    let github = |name: &str| match name {
        "WEBHOOK_SECRET" => env(name).or_else(|| env("GITHUB_WEBHOOK_SECRET")),
        _ => env(name),
    };
    if let Some([secret, app_id, private_key]) =
        all_or_none(ForgeKind::GitHub, GITHUB_VARIABLES, &github)?
    {
        webhooks.push(Webhook::github(
            secret,
            GitHubApp::new(&app_id, &private_key)?,
        ));
    }

    for (kind, variables) in INSTANCES {
        if let Some([url, token, secret]) = all_or_none(kind, variables, env)? {
            let (_, web_url) = check_instance(&url, Some(kind))
                .map_err(|cause| BotError::Config(format!("{}: {cause}", variables[0])))?;
            let account = Account {
                kind,
                web_url,
                token,
            };
            webhooks.push(Webhook::instance(secret, account));
        }
    }

    if webhooks.is_empty() {
        let mut message =
            String::from("no forge is configured. Set the variables of at least one:");
        for (kind, variables) in [(ForgeKind::GitHub, GITHUB_VARIABLES)]
            .into_iter()
            .chain(INSTANCES)
        {
            message.push_str(&format!("\n- {kind}: {}", variables.join(", ")));
        }
        return Err(BotError::Config(message));
    }
    Ok(webhooks)
}

/// The values of `variables`, or `None` when none is set. A forge with a few of them is a mistake
/// to report, not a forge to leave out.
fn all_or_none(kind: ForgeKind, variables: [&str; 3], env: Env) -> Result<Option<[String; 3]>> {
    let values = variables.map(env);
    let missing: Vec<&str> = variables
        .into_iter()
        .zip(&values)
        .filter(|(_, value)| value.is_none())
        .map(|(name, _)| name)
        .collect();
    match (missing.len(), values) {
        (0, [Some(a), Some(b), Some(c)]) => Ok(Some([a, b, c])),
        (3, _) => Ok(None),
        _ => Err(BotError::Config(format!(
            "{kind} also needs {}",
            missing.join(" and ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = include_str!("test_app_key.pem");
    const GITHUB: [(&str, &str); 3] = [
        ("WEBHOOK_SECRET", "s"),
        ("GITHUB_APP_ID", "1"),
        ("GITHUB_PRIVATE_KEY", KEY),
    ];
    const FORGEJO: [(&str, &str); 3] = [
        ("FORGEJO_URL", "https://codeberg.org/"),
        ("FORGEJO_TOKEN", "t"),
        ("FORGEJO_WEBHOOK_SECRET", "s"),
    ];
    const GITEA: [(&str, &str); 3] = [
        ("GITEA_URL", "https://git.example.com/gitea"),
        ("GITEA_TOKEN", "t"),
        ("GITEA_WEBHOOK_SECRET", "s"),
    ];
    const GITLAB: [(&str, &str); 3] = [
        ("GITLAB_URL", "https://gitlab.com"),
        ("GITLAB_TOKEN", "t"),
        ("GITLAB_WEBHOOK_SECRET", "s"),
    ];

    /// The routes served with `variables`, or why there is none.
    fn routes(variables: &[(&str, &str)]) -> std::result::Result<Vec<&'static str>, String> {
        let env = |name: &str| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| value.to_string())
        };
        webhooks(&env)
            .map(|webhooks| webhooks.iter().map(Webhook::path).collect())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn each_configured_forge_has_its_route_and_no_other_has_one() {
        let forges = [
            (GITHUB, "/webhook"),
            (FORGEJO, "/webhook/forgejo"),
            (GITEA, "/webhook/gitea"),
            (GITLAB, "/webhook/gitlab"),
        ];
        for combination in 1..1 << forges.len() {
            let chosen = forges.iter().enumerate();
            let (variables, expected): (Vec<_>, Vec<_>) = chosen
                .filter(|(index, _)| combination & (1 << index) != 0)
                .map(|(_, forge)| *forge)
                .unzip();
            assert_eq!(routes(&variables.concat()), Ok(expected));
        }
    }

    #[test]
    fn the_older_name_of_the_github_secret_still_works() {
        let variables = [("GITHUB_WEBHOOK_SECRET", "s"), GITHUB[1], GITHUB[2]];
        assert_eq!(routes(&variables), Ok(vec!["/webhook"]));
    }

    #[test]
    fn without_a_forge_the_variables_of_each_are_listed() {
        assert_eq!(
            routes(&[]).unwrap_err(),
            "\
no forge is configured. Set the variables of at least one:
- GitHub: WEBHOOK_SECRET, GITHUB_APP_ID, GITHUB_PRIVATE_KEY
- Forgejo: FORGEJO_URL, FORGEJO_TOKEN, FORGEJO_WEBHOOK_SECRET
- Gitea: GITEA_URL, GITEA_TOKEN, GITEA_WEBHOOK_SECRET
- GitLab: GITLAB_URL, GITLAB_TOKEN, GITLAB_WEBHOOK_SECRET"
        );
    }

    #[test]
    fn a_forge_with_a_few_of_its_variables_names_the_others() {
        for (variables, expected) in [
            (
                &GITHUB[..1],
                "GitHub also needs GITHUB_APP_ID and GITHUB_PRIVATE_KEY",
            ),
            (&FORGEJO[..2], "Forgejo also needs FORGEJO_WEBHOOK_SECRET"),
            (&GITLAB[1..], "GitLab also needs GITLAB_URL"),
        ] {
            // Another forge that is complete does not hide it.
            let variables = [variables, &GITEA].concat();
            assert_eq!(routes(&variables).unwrap_err(), expected);
        }
    }

    #[test]
    fn a_wrong_value_is_named_by_its_variable_and_not_repeated() {
        for (name, value) in [
            ("GITHUB_APP_ID", "hunter2"),
            ("GITHUB_PRIVATE_KEY", "hunter2"),
            ("FORGEJO_URL", "hunter2"),
            ("FORGEJO_URL", "https://bot:hunter2@git.example.com"),
        ] {
            let mut variables = [GITHUB, FORGEJO].concat();
            let variable = variables.iter_mut().find(|(key, _)| *key == name);
            variable.unwrap().1 = value;
            let error = routes(&variables).unwrap_err();
            assert!(error.contains(name), "{error}");
            assert!(!error.contains("hunter2"), "{error}");
        }

        let gitea_on_codeberg = [("GITEA_URL", "https://codeberg.org"), GITEA[1], GITEA[2]];
        let error = routes(&gitea_on_codeberg).unwrap_err();
        assert!(error.contains("codeberg.org runs Forgejo"), "{error}");
    }
}

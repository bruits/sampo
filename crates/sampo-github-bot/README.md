# Sampo's GitHub Bot

Bot that inspects pull requests and automatically requests Sampo changesets when needed. It runs as a GitHub App, and also serves Forgejo, Gitea, and GitLab.

Not sure what Sampo is? Don't know where to start? Check out Sampo's [documentation](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md).

## Usage

Install the [GitHub App](https://github.com/apps/sampo-s-bot) on your repository. It will automatically request changesets on new pull requests.

### On Forgejo, Gitea, and GitLab

The bot keeps one comment on each pull request or merge request, forks included. The comment says what its changesets would release, or how to add one. If the bot's account can write to the repository, it also approves the ones that have a changeset, and takes its approval back when the changeset goes away. Its approval counts as a review where a branch requires one, so give it read access only if a person has to review. Release PRs get no comment.

Sampo does not host an instance of the bot for codeberg.org or gitlab.com yet, so you run your own. If you would rather not run a service, [`sampo ci check`](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#checking-pull-requests) leaves the same comment from your CI. Use the bot to comment on merge requests from GitLab forks, or to serve many repositories without a workflow in each. A repository that has both gets a comment from each. The bot does not read the configuration of the repository: with [custom tags](https://github.com/bruits/sampo/blob/main/crates/sampo/README.md#changesets-section), or a `.sampo` directory that is not at the root, use `sampo ci check`.

1. Create an account for the bot, and an access token for it.

   | | Scopes of the token | To comment on a private repository | To approve |
   | --- | --- | --- | --- |
   | Forgejo, Gitea | `read:repository`, `write:issue`, `read:user` | Read access | Write access, and the `write:repository` scope |
   | GitLab | `api` | Reporter role | Developer role |

   On a public repository, the account needs no role to comment. On Forgejo and Gitea, if the account can write but its token lacks the `write:repository` scope, the bot still comments, and logs an error each time it tries to approve. On GitLab, a project access token comes with an account of its own.

2. Install the bot with `cargo install sampo-github-bot`, and run `sampo-github-bot` with the variables of each forge it serves. It listens on port 3000, or on `PORT`. Put it behind HTTPS.

   | | Address of the instance | Access token | Secret of the webhook | Route |
   | --- | --- | --- | --- | --- |
   | Forgejo | `FORGEJO_URL` | `FORGEJO_TOKEN` | `FORGEJO_WEBHOOK_SECRET` | `/webhook/forgejo` |
   | Gitea | `GITEA_URL` | `GITEA_TOKEN` | `GITEA_WEBHOOK_SECRET` | `/webhook/gitea` |
   | GitLab | `GITLAB_URL` | `GITLAB_TOKEN` | `GITLAB_WEBHOOK_SECRET` | `/webhook/gitlab` |

   For example, for Codeberg:

   ```sh
   FORGEJO_URL=https://codeberg.org FORGEJO_TOKEN=… FORGEJO_WEBHOOK_SECRET=… sampo-github-bot
   ```

3. Add a webhook to the repository, or to its organisation on Forgejo and Gitea. Give it the address of the bot with the route above, such as `https://bot.example.com/webhook/forgejo`, and a long random secret.
   - On Forgejo and Gitea, choose the `application/json` content type and the pull request events, synchronisation included.
   - On GitLab, put the secret in "Secret token" and choose "Merge request events".

   The bot answers as soon as it accepts a webhook, and logs the result of the check.

> [!NOTE]
> By default, Forgejo, Gitea, and GitLab send no webhook to a private address. If the bot runs on the same network as your instance, an administrator has to allow it. On Forgejo and Gitea, that is `ALLOWED_HOST_LIST` in the `[webhook]` section, which recent versions of Gitea move to `[security]`. On GitLab, it is in the outbound requests settings.

## Development

The bot is an [`axum`](https://docs.rs/axum/latest/axum/) service configured only by environment variables. The GitHub App takes `WEBHOOK_SECRET`, `GITHUB_APP_ID`, and `GITHUB_PRIVATE_KEY`, on the `/webhook` route. The other forges take the variables above, and `PORT` and `ADDR` are optional. Trying the App locally takes a real GitHub App and a tunnel (e.g. `ngrok http 3000`) so GitHub reaches your machine. The App needs to read contents, and to read and write pull requests.

The bot signs the App's tokens with [`jsonwebtoken`](https://docs.rs/jsonwebtoken/latest/jsonwebtoken/), then reads and writes through the `ForgeClient` of `sampo-core` on every forge, so a refactor of its requests keeps rate limits and key handling in mind. The tests send webhooks to its routes, and `src/payloads/` holds real ones captured on Forgejo, Gitea, and GitLab.

A release deploys the GitHub App to [Fly.io](https://fly.io) with `fly.toml`. A change to its configuration updates that file and the secrets set on Fly.io too.

Refer to [CONTRIBUTING.md](https://github.com/bruits/sampo/blob/main/CONTRIBUTING.md#getting-started) for development setup and workflow details.

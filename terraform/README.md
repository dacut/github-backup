# Deploying github-backup to AWS

This Terraform configuration runs github-backup on a schedule. It backs up
every repository of one GitHub organization or personal account to S3, from
github.com, GHE.com or GitHub Enterprise Server.

```text
EventBridge Scheduler ──▶ Step Functions ──▶ Lambda (plan, then one invocation per task)
                                │                    │
                                │                    └──▶ S3 (versioned)
                                └──▶ failed / no recent success ──▶ SNS ──▶ email
```

## What it creates

| File | Resources |
| --- | --- |
| `s3.tf` | The backup bucket: versioned, encrypted, private, with old versions expired after `noncurrent_version_retention_days` (skipped with `manage_bucket = false`) |
| `lambda.tf` | The function, its log group and role, and optionally a layer holding a private CA bundle |
| `state_machine.tf` | The state machine that plans, then fans out one task per repository |
| `schedule.tf` | The schedule that starts it |
| `alerts.tf` | An SNS topic, plus a rule and an alarm for failed runs and for no recent success |
| `test_events.tf` | Shareable test events, to run the function from the Lambda console |
| `secrets.tf` | Nothing: the token's SSM parameter is only *named* here (see below) |

The function can write to the bucket but cannot delete anything from it, so
the backup history survives a bug or a stolen credential. The bucket has
`prevent_destroy`, so `terraform destroy` fails rather than delete it.

## Deploying

1. Build the function (needs [cargo-lambda](https://www.cargo-lambda.info/)):

   ```sh
   cargo lambda build --release --arm64 --output-format zip
   ```

2. Configure the state backend and the variables:

   ```sh
   cd terraform
   cp example.s3.tfbackend mine.s3.tfbackend      # edit
   cp terraform.tfvars.example terraform.tfvars   # edit
   terraform init -backend-config=mine.s3.tfbackend
   ```

   Only `github_org` and `bucket_name` are required. Every variable is
   described in `variables.tf`. To keep the state locally instead, delete the
   `backend "s3" {}` block in `versions.tf`.

3. Apply, then store the token. `terraform output set_token_command` prints
   the exact command:

   ```sh
   terraform apply
   aws ssm put-parameter --overwrite --type SecureString \
     --name /github-backup/github-token --value "$GITHUB_TOKEN"
   ```

4. If you set `alert_email`, confirm the subscription email from AWS. Then
   start a run rather than wait for the schedule:

   ```sh
   $(terraform output -raw run_now_command)
   ```

## Testing from the Lambda console

The function's **Test** tab offers these shareable test events:

| Event | Payload | Effect |
| --- | --- | --- |
| `plan` | `{"action": "plan"}` | Lists the repositories and the tasks a run would consist of. Writes nothing, so it is the safe way to check the token and the settings. |
| `org` | `{"action": "backup", "part": "org"}` | Backs up the account-level data |
| `git` | `{"action": "backup", "part": "git", "repo": "<test_event_repo>"}` | Backs up one repository's git data |
| `metadata` | `{"action": "backup", "part": "metadata", "repo": "<test_event_repo>"}` | Backs up one repository's issues, pull requests, releases, ... |

`git` and `metadata` are created only when `test_event_repo` is set.

The console keeps shareable test events in a schema registry named
`lambda-testevent-schemas`, which every function in the region shares.
Terraform creates it by default. If it already exists, because some function
in the region already has a shareable test event or another deployment
created it, set `create_test_event_registry = false`. Set `test_events = false`
to create no test events at all.

Terraform owns these events. Changes made to them in the console are undone
by the next `terraform apply`.

## The GitHub token

The token is kept in an SSM SecureString parameter, by default
`/<name>/github-token`. You create and rotate it yourself. Terraform has no
resource or data source for it, so the token never enters the Terraform state.
The parameter may hold the bare token, or JSON such as `{"token": "ghp_..."}`.

A classic personal access token needs these scopes:

| Scope | Needed for |
| --- | --- |
| `read:project` | Projects. **Required** unless `backup_projects = false`. |
| `read:org` | Organization members and teams |
| `repo` | Private repositories and draft releases |

Repository settings such as webhooks, deploy keys and branch protection can be
read only by an admin. With a token that lacks admin rights, they are listed
under `skipped` in each `manifest.json`. A personal account's private
repositories are visible only to a token belonging to that account.

When the token expires, runs fail and the alert fires. Store a new token with
the same command.

## GitHub Enterprise Server

```hcl
github_url       = "https://github.example.com"
github_ca_bundle = "./corporate-ca.pem"     # if its certificate is from a private CA

# If the server is reachable only from inside a VPC:
vpc_subnet_ids         = ["subnet-..."]
vpc_security_group_ids = ["sg-..."]
```

Inside a VPC, the function still needs to reach S3 and SSM. Give the subnets
VPC endpoints for both services, or a NAT gateway.

## Backing up several owners

Each deployment backs up one organization or account. To back up several,
deploy this configuration once per owner, each with its own state key and its
own `name`. Deployments can share a bucket: every backup is written under
`<prefix>/<server>/<owner>/`, so they never overlap. Let one deployment
manage the bucket, and set `manage_bucket = false` in the others.

# Deploying github-backup to AWS

This directory is a Terraform module that runs github-backup on a schedule.
It backs up
every repository of one or more GitHub organizations or personal accounts to
S3, from github.com, GHE.com or GitHub Enterprise Server.

Each organization gets a pipeline of its own: its own schedule, state machine,
function, token and alarm, so that one organization's failures, slowness or
settings never affect another's. The pipelines share the bucket and the
alerts.

```text
EventBridge Scheduler ──▶ Step Functions ──▶ Lambda (plan, then one invocation per task)
                                │                    │
                                │                    └──▶ S3 (versioned)
                                └──▶ failed / no recent success ──▶ SNS ──▶ email
```

## What it creates

Shared by every organization:

| File | Resources |
| --- | --- |
| `s3.tf` | The backup bucket: versioned, encrypted, private, with old versions expired after `noncurrent_version_retention_days` (skipped with `manage_bucket = false`) |
| `alerts.tf` | An SNS topic, and a rule that sends it every failed run |
| `pipelines.tf` | One pipeline per entry in `orgs`, and optionally a layer holding a private CA bundle |
| `test_events.tf` | The schema registry the Lambda console keeps test events in |

One per organization, in `modules/pipeline/`:

| File | Resources |
| --- | --- |
| `lambda.tf` | The function, its log group and role |
| `state_machine.tf` | The state machine that plans, then fans out one task per repository |
| `schedule.tf` | The schedule that starts it |
| `alarm.tf` | An alarm for no recent success |
| `test_events.tf` | Shareable test events, to run the function from the Lambda console |
| `secrets.tf` | Nothing: the token's SSM parameter is only *named* here (see below) |

Each function can write to the bucket but cannot delete anything from it, so
the backup history survives a bug or a stolen credential. The bucket has
`prevent_destroy`, so `terraform destroy` fails rather than delete it.

## Deploying

The module has no backend or provider configuration of its own. A root
configuration calls it, and chooses where the state is kept, the region, and
the default tags. [`examples/basic`](examples/basic/main.tf) is one, ready to
edit.

1. Build the function (needs [cargo-lambda](https://www.cargo-lambda.info/)):

   ```sh
   cargo lambda build --release --arm64 --output-format zip
   ```

2. Configure the state backend and the module's settings:

   ```sh
   cd terraform/examples/basic
   cp example.s3.tfbackend mine.s3.tfbackend   # edit
   $EDITOR main.tf                             # the region and the module's settings
   terraform init -backend-config=mine.s3.tfbackend
   ```

   Only `orgs` and `bucket_name` are required. Every setting is described in
   `variables.tf`. To keep the state locally instead, delete the
   `backend "s3" {}` block in `main.tf`.

3. Apply, then store the tokens. `terraform output set_token_commands` prints
   the exact commands, one per token parameter:

   ```sh
   terraform apply
   aws ssm put-parameter --overwrite --type SecureString \
     --name /github-backup-my-org/github-token --value "$GITHUB_TOKEN"
   ```

4. If you set `alert_email`, confirm the subscription email from AWS. Then
   start a run rather than wait for the schedule:

   ```sh
   $(terraform output -json run_now_commands | jq -r '.["my-org"]')
   ```

### From a repository of your own

To keep your configuration (the backend, the alert address, the list of
organizations) in a repository of your own, copy `examples/basic` into it, and
point `source` at this repository:

- **A git submodule** of this repository, pinned to a release, with
  `source = "./github-backup/terraform"`. The function is built inside the
  submodule (`cd github-backup && cargo lambda build ...`), where the module
  finds it by default, so the Terraform and the function always come from the
  same commit.
- **A git source**, `source = "git::https://github.com/dacut/github-backup.git//terraform?ref=<tag>"`.
  Terraform downloads only the Terraform, so build the function from the same
  tag yourself and give its path in `lambda_zip`.

## Organizations

`orgs` maps each organization or account login to its settings. Most global
settings can be overridden for one organization; the description of `orgs` in
`variables.tf` lists which.

```hcl
orgs = {
  my-org = {}
  my-account = {
    github_token_parameter = "/github-backup/my-account"
    backup_projects        = false
    schedule               = "cron(0 5 * * ? *)"
  }
}
```

The pipeline of `my-org` is named `<pipeline_name_prefix>-my-org`
(`github-backup-my-org` by default; `pipeline_name_prefix` defaults to `name`),
which is the name of its function, state machine and schedule. Set `name` in
its entry to choose another.

Adding an organization adds a pipeline; removing one destroys its pipeline but
leaves its backups in the bucket. Every pipeline writes under
`<prefix>/<server>/<owner>/`, so they never overlap.

Organizations can share a token (set the global `github_token_parameter`), or
each have their own (the default). Pipelines that share a token share its rate
limit too, so give them different schedules if they are large.

## Testing from the Lambda console

Each function's **Test** tab offers these shareable test events:

| Event | Payload | Effect |
| --- | --- | --- |
| `plan` | `{"action": "plan"}` | Lists the repositories and the tasks a run would consist of. Writes nothing, so it is the safe way to check the token and the settings. |
| `org` | `{"action": "backup", "part": "org"}` | Backs up the account-level data |
| `git` | `{"action": "backup", "part": "git", "repo": "<test_event_repo>"}` | Backs up one repository's git data |
| `metadata` | `{"action": "backup", "part": "metadata", "repo": "<test_event_repo>"}` | Backs up one repository's issues, pull requests, releases, ... |

`git` and `metadata` are created only when the organization's
`test_event_repo` is set in `orgs`.

The console keeps shareable test events in a schema registry named
`lambda-testevent-schemas`, which every function in the region shares.
Terraform creates it by default. If it already exists, because some function
in the region already has a shareable test event or another deployment
created it, set `create_test_event_registry = false`. Set `test_events = false`
to create no test events at all.

Terraform owns these events. Changes made to them in the console are undone
by the next `terraform apply`.

## The GitHub token

Each organization's token is kept in an SSM SecureString parameter, by
default `/<pipeline name>/github-token`. You create and rotate it yourself. Terraform has no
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

Organizations on different servers need separate instances of the module,
each with its own `name`, in one root configuration or several. They can
share a bucket: let one manage it, and set `manage_bucket = false` in the
others.

## Upgrading from a single-organization deployment

Earlier versions of this directory were a root configuration that backed up
one organization, named by `github_org`. To keep such a deployment's resources
rather than replace them:

1. Make a root configuration that calls this module, starting from
   `examples/basic`, with the old deployment's backend settings, so that it
   uses the same state. Carry over the old `terraform.tfvars` as the module's
   settings, with these changes:

   - `region` and `tags` go to the `provider "aws"` block. Set the `Project`
     default tag to the old `name`, which is what it used to be.
   - `import_existing_bucket` goes; the bucket is already in the state.
   - `github_org` becomes an entry in `orgs`, and settings meant for that
     organization only can move into it.
   - Keep `name`, so that the shared resources (the alerts topic and its
     email subscription, the failure rule) keep their names and are not
     replaced, and make the pipeline keep the old name as well:

     ```hcl
     name = "github-backup-my-org" # as before
     orgs = {
       my-org = {
         name                   = "github-backup-my-org"         # as before
         github_token_parameter = "/github-backup-my-org/github-token" # the old default: /<name>/github-token
       }
     }
     ```

2. Tell Terraform where the existing resources are now, by writing
   `moved.tf` next to `main.tf`. After `terraform init`:

   ```sh
   OWNER=my-org
   terraform state list | grep -v '^data\.' | sed -E 's/\[[0-9]+\]$//' | sort -u \
     | while read -r address; do
         case "$address" in
           aws_cloudwatch_log_group.*|aws_cloudwatch_metric_alarm.*|aws_iam_role.*|aws_iam_role_policy.*|aws_iam_role_policy_attachment.*|aws_lambda_function.*|aws_scheduler_schedule.*|aws_schemas_schema.*|aws_sfn_state_machine.*)
             to="module.github_backup.module.pipeline[\"$OWNER\"].$address" ;;
           *)
             to="module.github_backup.$address" ;;
         esac
         printf 'moved {\n  from = %s\n  to   = %s\n}\n\n' "$address" "$to"
       done > moved.tf
   ```

3. `terraform plan` should show every resource as moved, and nothing to add
   or destroy; at most the function is updated in place, because its package
   is found at another path. If it shows the SNS topic or the failure rule
   being replaced, `name` changed; if it shows the function or state machine
   being replaced, the pipeline's name did. Apply. `moved.tf` can stay, or go
   once every copy of the state has been through it.

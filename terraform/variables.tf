variable "name" {
  description = "Name given to the Lambda function, state machine, and related resources. Must be unique in the account and region, so give each deployment its own."
  type        = string
  default     = "github-backup"

  validation {
    # Leaves room for the longest suffix ("-state-machine") within IAM's
    # 64-character limit on role names.
    condition     = can(regex("^[A-Za-z0-9_-]{1,50}$", var.name))
    error_message = "Use 1 to 50 letters, digits, hyphens and underscores."
  }
}

variable "region" {
  description = "AWS region to deploy into. Must be the region the bucket is in. Leave null to use the provider's default (AWS_REGION, or the profile's region)."
  type        = string
  default     = null
}

variable "tags" {
  description = "Extra tags for every resource."
  type        = map(string)
  default     = {}
}

# --- What to back up ---

variable "github_org" {
  description = <<-EOT
    GitHub organization or personal account whose repositories are backed up.
    For a personal account, only a token belonging to that account sees its
    private repositories.
  EOT
  type        = string

  validation {
    condition     = can(regex("^[A-Za-z0-9-]+$", var.github_org))
    error_message = "Must be a GitHub login: letters, digits and hyphens."
  }
}

variable "github_url" {
  description = <<-EOT
    Root URL of the GitHub server, such as https://github.example.com for
    GitHub Enterprise Server or https://acme.ghe.com for GHE.com. The API URL
    is derived from it. Leave null for github.com.
  EOT
  type        = string
  default     = null

  validation {
    condition     = var.github_url == null || can(regex("^https?://[^/?#@]+/?$", var.github_url))
    error_message = "Give the server's root URL, such as https://github.example.com."
  }
}

variable "github_api_url" {
  description = "REST API URL, if it cannot be derived from github_url. Normally left null."
  type        = string
  default     = null
}

variable "github_ca_bundle" {
  description = <<-EOT
    Path to a PEM file of extra certificate authorities to trust, for a server
    whose certificate comes from a private CA. It is shipped to the function
    in a Lambda layer. The system's trust store is used as well.
  EOT
  type        = string
  default     = null

  validation {
    condition     = var.github_ca_bundle == null || can(file(var.github_ca_bundle))
    error_message = "The file does not exist or cannot be read."
  }
}

variable "github_token_parameter" {
  description = <<-EOT
    Name of the SSM SecureString parameter, in this region, that holds the
    GitHub token. Terraform does not create or read it. Defaults to
    /<name>/github-token.
  EOT
  type        = string
  default     = null

  validation {
    condition     = var.github_token_parameter == null || can(regex("^/[^:]+$", var.github_token_parameter))
    error_message = "Give the parameter's full name, starting with \"/\" (not its ARN)."
  }
}

variable "backup_projects" {
  description = <<-EOT
    Back up Projects (v2). This needs a token with the read:project scope;
    without it the org task fails, on purpose, so that a missing permission is
    noticed. Set to false to leave projects out.
  EOT
  type        = bool
  default     = true
}

variable "backup_attachments" {
  description = "Download images and files attached to issues, pull requests, comments, discussions and release notes."
  type        = bool
  default     = true
}

# --- Where to ---

variable "bucket_name" {
  description = "S3 bucket that receives the backups. It must be in the deployment's region."
  type        = string
}

variable "manage_bucket" {
  description = <<-EOT
    Create and configure the bucket (versioning, retention, encryption, public
    access block). Set to false to write to a bucket managed elsewhere, such
    as one shared with another deployment that backs up a different owner;
    that bucket should be versioned, or the backups have no history.
  EOT
  type        = bool
  default     = true
}

variable "import_existing_bucket" {
  description = "With manage_bucket, adopt a bucket that already exists instead of creating it. Its existing settings are replaced by this configuration's."
  type        = bool
  default     = false
}

variable "bucket_prefix" {
  description = <<-EOT
    Key prefix for everything this backup writes, leaving room in the bucket
    for other things. Under it, each backup goes in <server>/<owner>/, so
    deployments for different owners can share a bucket and prefix.
  EOT
  type        = string
  default     = "github"
}

# --- Retention (only with manage_bucket) ---

variable "noncurrent_version_retention_days" {
  description = <<-EOT
    How long a superseded version of a backup object is kept. Every changed file
    is written as a new version, so this is how far back you can go to recover
    from, say, a force-push or a deleted issue.
  EOT
  type        = number
  default     = 90

  validation {
    condition     = var.noncurrent_version_retention_days >= 1
    error_message = "Must be at least 1 day."
  }
}

variable "noncurrent_versions_always_kept" {
  description = "This many of the most recent superseded versions of each object are kept regardless of age."
  type        = number
  default     = 3

  validation {
    condition     = var.noncurrent_versions_always_kept >= 0 && var.noncurrent_versions_always_kept <= 100
    error_message = "Must be between 0 and 100."
  }
}

# --- Schedule ---

variable "schedule" {
  description = "When to run, as an EventBridge Scheduler expression."
  type        = string
  default     = "cron(0 3 * * ? *)"
}

variable "schedule_timezone" {
  description = "Time zone the schedule is expressed in."
  type        = string
  default     = "UTC"
}

variable "schedule_enabled" {
  description = "Set to false to deploy everything but not run on a schedule (for example, until the GitHub token is in place)."
  type        = bool
  default     = true
}

# --- Alerting ---

variable "alert_email" {
  description = "Address to email when a backup run fails or backups stop succeeding. The recipient must confirm the subscription. Leave null to create the SNS topic without a subscriber."
  type        = string
  default     = null
}

variable "stale_backup_alarm_days" {
  description = <<-EOT
    Alarm if this many days pass without a fully successful run. This catches
    what a failure notification cannot: a schedule that silently stopped firing.
    Between 1 and 7; 0 disables the alarm (do that if the schedule is less
    frequent than daily).
  EOT
  type        = number
  default     = 2

  validation {
    condition     = var.stale_backup_alarm_days >= 0 && var.stale_backup_alarm_days <= 7 && floor(var.stale_backup_alarm_days) == var.stale_backup_alarm_days
    error_message = "Must be a whole number from 0 to 7."
  }
}

# --- Lambda console test events ---

variable "test_events" {
  description = "Create shareable test events (plan, org, and with test_event_repo also git and metadata), to run the function from the Test tab of the Lambda console."
  type        = bool
  default     = true
}

variable "create_test_event_registry" {
  description = <<-EOT
    Create the region's lambda-testevent-schemas registry, where the Lambda
    console keeps shareable test events. Set to false if it already exists:
    if any function in this account and region already has a shareable test
    event, or another deployment created it.
  EOT
  type        = bool
  default     = true
}

variable "test_event_repo" {
  description = "A repository to put in the git and metadata test events. Leave null to create only the plan and org events."
  type        = string
  default     = null

  validation {
    condition     = var.test_event_repo == null || (can(regex("^[A-Za-z0-9._-]{1,100}$", var.test_event_repo)) && !contains([".", ".."], coalesce(var.test_event_repo, "x")))
    error_message = "Must be a repository name: up to 100 letters, digits, hyphens, underscores and dots."
  }
}

# --- Network ---

variable "vpc_subnet_ids" {
  description = <<-EOT
    Run the function in these VPC subnets, for a GitHub Enterprise Server that
    is not reachable from the internet. Leave empty to run outside any VPC.
    The subnets need a route to S3, SSM and the GitHub server (VPC endpoints
    for S3 and SSM, or a NAT gateway).
  EOT
  type        = list(string)
  default     = []
}

variable "vpc_security_group_ids" {
  description = "Security groups for the function, with vpc_subnet_ids. They must allow outbound HTTPS."
  type        = list(string)
  default     = []
}

# --- Sizing ---

variable "lambda_zip" {
  description = "Path to the built function package. Defaults to where `cargo lambda build --release --arm64 --output-format zip` puts it."
  type        = string
  default     = null
}

variable "lambda_memory_mb" {
  description = "Function memory. Also determines CPU, which is what a large git fetch is limited by."
  type        = number
  default     = 4096
}

variable "lambda_ephemeral_storage_mb" {
  description = "Scratch disk. A git mirror needs about twice the repository's size."
  type        = number
  default     = 8192
}

variable "max_concurrency" {
  description = "How many backup tasks run at once. All of them share one GitHub token's rate limit."
  type        = number
  default     = 4
}

variable "github_concurrency" {
  description = "Simultaneous requests to GitHub within one task, from 1 to 32. Leave null for the function's default (8)."
  type        = number
  default     = null
}

variable "github_max_rate_limit_wait_seconds" {
  description = "Longest a task sleeps for GitHub's rate limit to reset before failing (and being retried). Leave null for the function's default (300)."
  type        = number
  default     = null
}

variable "lambda_insights_layer_arn" {
  description = <<-EOT
    ARN of the CloudWatch Lambda Insights extension layer, to record each
    invocation's CPU time, memory, network and disk use. It must be the Arm64
    layer of the deployment's region, as listed at
    https://docs.aws.amazon.com/AmazonCloudWatch/latest/monitoring/Lambda-Insights-extension-versionsARM.html
    (for example arn:aws:lambda:us-west-2:580247275435:layer:LambdaInsightsExtension-Arm64:35).
    Leave null to leave Lambda Insights off. It is billed as CloudWatch
    metrics and logs.
  EOT
  type        = string
  default     = null

  validation {
    condition     = var.lambda_insights_layer_arn == null || can(regex("^arn:[^:]+:lambda:[^:]+:[0-9]+:layer:LambdaInsightsExtension-Arm64:[0-9]+$", var.lambda_insights_layer_arn))
    error_message = "Give the full ARN, with its version, of the Arm64 (not x86-64) LambdaInsightsExtension layer."
  }
}

variable "log_retention_days" {
  description = "How long to keep the function's CloudWatch logs."
  type        = number
  default     = 90
}

variable "log_level" {
  description = "Function log level: error, warn, info, debug, or trace."
  type        = string
  default     = "info"
}

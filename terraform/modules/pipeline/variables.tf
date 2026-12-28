# Every variable is set by the root configuration, which documents them for
# users (../../variables.tf). Validation of values that can be set per
# organization happens here, where the per-organization and the global values
# have already been combined.

variable "name" {
  description = "Name of the function, state machine, schedule and related resources."
  type        = string

  validation {
    # Leaves room for the longest suffix ("-state-machine") within IAM's
    # 64-character limit on role names.
    condition     = can(regex("^[A-Za-z0-9_-]{1,50}$", var.name))
    error_message = "Pipeline names must be 1 to 50 letters, digits, hyphens and underscores. For a long organization name, set a shorter one with orgs.<org>.name."
  }
}

# --- What to back up ---

variable "github_org" {
  description = "GitHub organization or personal account to back up."
  type        = string
}

variable "github_url" {
  description = "Root URL of the GitHub server, or null for github.com."
  type        = string
  default     = null
}

variable "github_api_url" {
  description = "REST API URL, or null to derive it from github_url."
  type        = string
  default     = null
}

variable "ca_bundle" {
  description = "The layer holding extra certificate authorities, and the path the bundle has in the function, or null."
  type = object({
    layer_arn = string
    path      = string
  })
  default = null
}

variable "github_token_parameter" {
  description = "SSM parameter holding the GitHub token, or null for /<name>/github-token."
  type        = string
  default     = null

  validation {
    condition     = var.github_token_parameter == null || can(regex("^/[^:]+$", var.github_token_parameter))
    error_message = "Give the token parameter's full name, starting with \"/\" (not its ARN)."
  }
}

variable "github_concurrency" {
  description = "Simultaneous requests to GitHub within one task, or null for the function's default."
  type        = number
  default     = null
}

variable "github_max_rate_limit_wait_seconds" {
  description = "Longest a task sleeps for GitHub's rate limit to reset, or null for the function's default."
  type        = number
  default     = null
}

variable "backup_projects" {
  description = "Back up Projects (v2)."
  type        = bool
}

variable "backup_attachments" {
  description = "Download attachments."
  type        = bool
}

# --- Where to ---

variable "bucket_name" {
  description = "S3 bucket that receives the backups."
  type        = string
}

variable "prefix" {
  description = "Key prefix inside the bucket: empty, or ending in \"/\"."
  type        = string
}

# --- Schedule and alerting ---

variable "schedule" {
  description = "EventBridge Scheduler expression."
  type        = string
}

variable "schedule_timezone" {
  description = "Time zone the schedule is expressed in."
  type        = string
}

variable "schedule_enabled" {
  description = "Whether the schedule runs."
  type        = bool
}

variable "alerts_topic_arn" {
  description = "SNS topic that the staleness alarm notifies."
  type        = string
}

variable "stale_backup_alarm_days" {
  description = "Alarm after this many days without a fully successful run; 0 for no alarm."
  type        = number

  validation {
    condition     = var.stale_backup_alarm_days >= 0 && var.stale_backup_alarm_days <= 7 && floor(var.stale_backup_alarm_days) == var.stale_backup_alarm_days
    error_message = "stale_backup_alarm_days must be a whole number from 0 to 7."
  }
}

# --- Lambda console test events ---

variable "test_events" {
  description = "Create shareable test events for the function."
  type        = bool
}

variable "test_event_registry" {
  description = "Name of the schema registry that holds shareable test events."
  type        = string
}

variable "test_event_repo" {
  description = "A repository for the git and metadata test events, or null."
  type        = string
  default     = null

  validation {
    condition     = var.test_event_repo == null || (can(regex("^[A-Za-z0-9._-]{1,100}$", var.test_event_repo)) && !contains([".", ".."], coalesce(var.test_event_repo, "x")))
    error_message = "test_event_repo must be a repository name: up to 100 letters, digits, hyphens, underscores and dots."
  }
}

# --- Network ---

variable "vpc_subnet_ids" {
  description = "VPC subnets to run the function in, or empty."
  type        = list(string)
  default     = []
}

variable "vpc_security_group_ids" {
  description = "Security groups for the function, with vpc_subnet_ids."
  type        = list(string)
  default     = []
}

# --- Sizing ---

variable "lambda_zip" {
  description = "Path to the built function package."
  type        = string
}

variable "lambda_memory_mb" {
  description = "Function memory."
  type        = number
}

variable "lambda_ephemeral_storage_mb" {
  description = "Function scratch disk."
  type        = number
}

variable "max_concurrency" {
  description = "How many backup tasks run at once."
  type        = number
}

variable "lambda_insights_layer_arn" {
  description = "ARN of the Lambda Insights extension layer, or null."
  type        = string
  default     = null
}

variable "log_retention_days" {
  description = "How long to keep the function's logs."
  type        = number
}

variable "log_level" {
  description = "Function log level."
  type        = string
}

# One pipeline per GitHub organization or account in var.orgs, each with its
# own function, state machine, schedule, token and staleness alarm
# (modules/pipeline). They share the bucket, the alerts topic, the failure rule,
# and the CA bundle layer below.
#
# Each pipeline writes under <prefix><server>/<owner>/, so they never overlap,
# and each function's role may write only under the shared prefix.

locals {
  lambda_zip = coalesce(var.lambda_zip, "${path.module}/../target/lambda/github-backup/bootstrap.zip")

  # Layers are unpacked under /opt.
  ca_bundle_path = "/opt/github-ca-bundle.pem"

  # A setting given for an organization wins over the global one.
  pipelines = {
    for org, settings in var.orgs : org => {
      name                               = coalesce(settings.name, "${coalesce(var.pipeline_name_prefix, var.name)}-${lower(org)}")
      github_token_parameter             = settings.github_token_parameter != null ? settings.github_token_parameter : var.github_token_parameter
      backup_projects                    = settings.backup_projects != null ? settings.backup_projects : var.backup_projects
      backup_attachments                 = settings.backup_attachments != null ? settings.backup_attachments : var.backup_attachments
      schedule                           = settings.schedule != null ? settings.schedule : var.schedule
      schedule_timezone                  = settings.schedule_timezone != null ? settings.schedule_timezone : var.schedule_timezone
      schedule_enabled                   = settings.schedule_enabled != null ? settings.schedule_enabled : var.schedule_enabled
      stale_backup_alarm_days            = settings.stale_backup_alarm_days != null ? settings.stale_backup_alarm_days : var.stale_backup_alarm_days
      max_concurrency                    = settings.max_concurrency != null ? settings.max_concurrency : var.max_concurrency
      github_concurrency                 = settings.github_concurrency != null ? settings.github_concurrency : var.github_concurrency
      github_max_rate_limit_wait_seconds = settings.github_max_rate_limit_wait_seconds != null ? settings.github_max_rate_limit_wait_seconds : var.github_max_rate_limit_wait_seconds
      lambda_memory_mb                   = settings.lambda_memory_mb != null ? settings.lambda_memory_mb : var.lambda_memory_mb
      lambda_ephemeral_storage_mb        = settings.lambda_ephemeral_storage_mb != null ? settings.lambda_ephemeral_storage_mb : var.lambda_ephemeral_storage_mb
      test_event_repo                    = settings.test_event_repo
    }
  }
}

module "pipeline" {
  source   = "./modules/pipeline"
  for_each = local.pipelines

  name       = each.value.name
  github_org = each.key

  github_url                         = var.github_url
  github_api_url                     = var.github_api_url
  ca_bundle                          = var.github_ca_bundle == null ? null : { layer_arn = aws_lambda_layer_version.ca_bundle[0].arn, path = local.ca_bundle_path }
  github_token_parameter             = each.value.github_token_parameter
  github_concurrency                 = each.value.github_concurrency
  github_max_rate_limit_wait_seconds = each.value.github_max_rate_limit_wait_seconds
  backup_projects                    = each.value.backup_projects
  backup_attachments                 = each.value.backup_attachments

  bucket_name = var.bucket_name
  prefix      = local.prefix

  schedule                = each.value.schedule
  schedule_timezone       = each.value.schedule_timezone
  schedule_enabled        = each.value.schedule_enabled
  alerts_topic_arn        = aws_sns_topic.alerts.arn
  stale_backup_alarm_days = each.value.stale_backup_alarm_days

  test_events         = var.test_events
  test_event_registry = local.test_event_registry
  test_event_repo     = each.value.test_event_repo

  vpc_subnet_ids         = var.vpc_subnet_ids
  vpc_security_group_ids = var.vpc_security_group_ids

  lambda_zip                  = local.lambda_zip
  lambda_memory_mb            = each.value.lambda_memory_mb
  lambda_ephemeral_storage_mb = each.value.lambda_ephemeral_storage_mb
  max_concurrency             = each.value.max_concurrency
  lambda_insights_layer_arn   = var.lambda_insights_layer_arn
  log_retention_days          = var.log_retention_days
  log_level                   = var.log_level
}

# --- Private certificate authority (optional) -------------------------------

data "archive_file" "ca_bundle" {
  count = var.github_ca_bundle == null ? 0 : 1

  type        = "zip"
  output_path = "${path.module}/.build/ca-bundle.zip"

  source {
    content  = file(var.github_ca_bundle)
    filename = basename(local.ca_bundle_path)
  }
}

resource "aws_lambda_layer_version" "ca_bundle" {
  count = var.github_ca_bundle == null ? 0 : 1

  layer_name               = "${var.name}-ca-bundle"
  description              = "Certificate authorities trusted for ${coalesce(var.github_url, "GitHub")}"
  filename                 = data.archive_file.ca_bundle[0].output_path
  source_code_hash         = data.archive_file.ca_bundle[0].output_base64sha256
  compatible_runtimes      = ["provided.al2023"]
  compatible_architectures = ["arm64"]
}

output "bucket" {
  description = "Where the backups are. Each owner's go under <server>/<owner>/ inside it."
  value       = "s3://${var.bucket_name}/${local.prefix}"
}

output "alerts_topic_arn" {
  description = "SNS topic that failure and staleness alerts are sent to."
  value       = aws_sns_topic.alerts.arn
}

output "pipelines" {
  description = <<-EOT
    Each organization's pipeline: its name, state machine, function, token
    parameter, and the commands to store its token and to start a run.
  EOT
  value       = module.pipeline
}

output "set_token_commands" {
  description = "Store the GitHub tokens, one command per parameter. Run to create the parameters, and again whenever a token is rotated."
  value       = distinct([for pipeline in module.pipeline : pipeline.set_token_command])
}

output "run_now_commands" {
  description = "Start a backup run immediately, by organization."
  value       = { for org, pipeline in module.pipeline : org => pipeline.run_now_command }
}

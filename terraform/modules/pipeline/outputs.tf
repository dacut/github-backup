output "name" {
  description = "Name of the function, state machine and schedule."
  value       = var.name
}

output "state_machine_arn" {
  description = "The state machine that performs a backup run."
  value       = aws_sfn_state_machine.backup.arn
}

output "function_name" {
  description = "The Lambda function that performs each backup task."
  value       = aws_lambda_function.backup.function_name
}

output "github_token_parameter" {
  description = "Name of the SSM parameter that must hold the GitHub token. Not managed by Terraform."
  value       = local.github_token_parameter
}

output "set_token_command" {
  description = "Stores the GitHub token. Run to create the parameter, and again whenever the token is rotated."
  value       = "aws ssm put-parameter --region ${local.region} --overwrite --type SecureString --name ${local.github_token_parameter} --value \"$GITHUB_TOKEN\""
}

output "run_now_command" {
  description = "Starts a backup run immediately."
  value       = "aws stepfunctions start-execution --region ${local.region} --state-machine-arn ${aws_sfn_state_machine.backup.arn}"
}

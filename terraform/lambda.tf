# The backup function: one Rust binary that handles every kind of task.

locals {
  lambda_zip = coalesce(var.lambda_zip, "${path.module}/../target/lambda/github-backup/bootstrap.zip")

  # Layers are unpacked under /opt.
  ca_bundle_path = "/opt/github-ca-bundle.pem"
  in_vpc         = length(var.vpc_subnet_ids) > 0
  insights       = var.lambda_insights_layer_arn != null

  # Unset settings are left out, so that the function's own defaults apply.
  lambda_environment = {
    for key, value in {
      GITHUB_ORG                         = var.github_org
      GITHUB_URL                         = var.github_url
      GITHUB_API_URL                     = var.github_api_url
      GITHUB_CA_BUNDLE                   = var.github_ca_bundle == null ? null : local.ca_bundle_path
      GITHUB_TOKEN_PARAMETER             = local.github_token_parameter
      GITHUB_CONCURRENCY                 = var.github_concurrency == null ? null : tostring(var.github_concurrency)
      GITHUB_MAX_RATE_LIMIT_WAIT_SECONDS = var.github_max_rate_limit_wait_seconds == null ? null : tostring(var.github_max_rate_limit_wait_seconds)
      BACKUP_BUCKET                      = var.bucket_name
      BACKUP_PREFIX                      = local.prefix
      BACKUP_PROJECTS                    = tostring(var.backup_projects)
      BACKUP_ATTACHMENTS                 = tostring(var.backup_attachments)
      LOG_LEVEL                          = var.log_level
    } : key => value if value != null
  }
}

resource "aws_cloudwatch_log_group" "lambda" {
  name              = "/aws/lambda/${var.name}"
  retention_in_days = var.log_retention_days
}

resource "aws_lambda_function" "backup" {
  function_name = var.name
  description   = "Backs up the GitHub account ${var.github_org} to s3://${var.bucket_name}/${local.prefix}"
  role          = aws_iam_role.lambda.arn

  runtime       = "provided.al2023"
  handler       = "bootstrap"
  architectures = ["arm64"]

  filename         = local.lambda_zip
  source_code_hash = fileexists(local.lambda_zip) ? filebase64sha256(local.lambda_zip) : null
  layers           = concat(aws_lambda_layer_version.ca_bundle[*].arn, local.insights ? [var.lambda_insights_layer_arn] : [])

  # The maximum. Each invocation handles one task, and the state machine
  # retries a task that runs out of time; the slow parts resume where they
  # stopped.
  timeout     = 900
  memory_size = var.lambda_memory_mb

  ephemeral_storage {
    size = var.lambda_ephemeral_storage_mb
  }

  environment {
    variables = local.lambda_environment
  }

  dynamic "vpc_config" {
    for_each = local.in_vpc ? [1] : []

    content {
      subnet_ids         = var.vpc_subnet_ids
      security_group_ids = var.vpc_security_group_ids
    }
  }

  logging_config {
    log_format = "Text" # the function emits JSON lines itself
    log_group  = aws_cloudwatch_log_group.lambda.name
  }

  depends_on = [aws_iam_role_policy.lambda, aws_iam_role_policy_attachment.lambda_vpc, aws_iam_role_policy_attachment.lambda_insights]

  lifecycle {
    precondition {
      condition     = fileexists(local.lambda_zip)
      error_message = "The function package ${local.lambda_zip} does not exist. Build it first with `cargo lambda build --release --arm64 --output-format zip`."
    }
    precondition {
      condition     = !local.insights || split(":", var.lambda_insights_layer_arn)[3] == local.region
      error_message = "lambda_insights_layer_arn is the layer of another region; Lambda accepts only layers of its own."
    }
    precondition {
      condition     = local.in_vpc == (length(var.vpc_security_group_ids) > 0)
      error_message = "Give vpc_subnet_ids and vpc_security_group_ids together, or neither."
    }
  }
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

# --- Permissions ------------------------------------------------------------

resource "aws_iam_role" "lambda" {
  name        = "${var.name}-lambda"
  description = "Execution role of the ${var.name} function"

  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Action    = "sts:AssumeRole"
      Principal = { Service = "lambda.amazonaws.com" }
    }]
  })
}

resource "aws_iam_role_policy" "lambda" {
  name = "backup"
  role = aws_iam_role.lambda.id

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "WriteLogs"
        Effect   = "Allow"
        Action   = ["logs:CreateLogStream", "logs:PutLogEvents"]
        Resource = "${aws_cloudwatch_log_group.lambda.arn}:*"
      },
      {
        Sid      = "ReadGitHubToken"
        Effect   = "Allow"
        Action   = "ssm:GetParameter"
        Resource = local.github_token_parameter_arn
      },
      {
        # Needed for more than listing: without it, S3 answers a HEAD for a
        # missing object with 403 instead of 404, and "not backed up yet"
        # becomes indistinguishable from "not allowed". It must not be
        # narrowed with an s3:prefix condition, either: a HEAD request has no
        # prefix, so such a condition never matches and the 403 comes back.
        Sid      = "ListBackups"
        Effect   = "Allow"
        Action   = "s3:ListBucket"
        Resource = local.bucket_arn
      },
      {
        # Deliberately no s3:DeleteObject or s3:DeleteObjectVersion. The
        # function can add versions but cannot remove any, so neither a bug
        # nor a stolen credential can destroy backup history.
        Sid      = "ReadAndWriteBackups"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:PutObject", "s3:AbortMultipartUpload"]
        Resource = "${local.bucket_arn}/${local.prefix}*"
      },
    ]
  })
}

# Creating and removing the network interfaces a function in a VPC runs with.
resource "aws_iam_role_policy_attachment" "lambda_vpc" {
  count = local.in_vpc ? 1 : 0

  role       = aws_iam_role.lambda.name
  policy_arn = "arn:${local.partition}:iam::aws:policy/service-role/AWSLambdaENIManagementAccess"
}

# Lambda Insights: lets its extension write the per-invocation performance
# records to the /aws/lambda-insights log group, from which CloudWatch derives
# its metrics. In a VPC the extension also needs a route to CloudWatch Logs.
resource "aws_iam_role_policy_attachment" "lambda_insights" {
  count = local.insights ? 1 : 0

  role       = aws_iam_role.lambda.name
  policy_arn = "arn:${local.partition}:iam::aws:policy/CloudWatchLambdaInsightsExecutionRolePolicy"
}

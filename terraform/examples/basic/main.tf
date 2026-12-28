# A root configuration that deploys github-backup. Copy this directory, or
# use it in place, and edit the module's settings below. Every setting is
# described in ../../variables.tf.

terraform {
  required_version = ">= 1.9"

  # Partial configuration: supply the rest with
  #   terraform init -backend-config=<file>.s3.tfbackend
  # See example.s3.tfbackend. To keep the state locally instead, delete this
  # block.
  backend "s3" {}

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
}

provider "aws" {
  # Must be the bucket's region. Leave it out to use AWS_REGION, or the
  # profile's region.
  region = "us-east-1"

  default_tags {
    tags = { Project = "github-backup" }
  }
}

module "github_backup" {
  # This repository, from a checkout. From a copy of this directory elsewhere,
  # point at a checkout (a git submodule, say), or at a release:
  #   source = "git::https://github.com/dacut/github-backup.git//terraform?ref=<tag>"
  # in which case also set lambda_zip, as the function is not built inside
  # what Terraform downloads.
  source = "../.."

  # The organizations and personal accounts to back up, each with a pipeline
  # of its own. An entry can override most global settings for that one
  # organization; see the description of orgs.
  orgs = {
    my-org = {}
    # my-account = { backup_projects = false, schedule = "cron(0 5 * * ? *)" }
  }

  bucket_name = "my-github-backups" # must be globally unique if created here

  # alert_email = "ops@example.com"

  # Lambda console test events. For "git" and "metadata" events as well, set
  # test_event_repo in an organization's entry: my-org = { test_event_repo = "my-repo" }
  # If lambda-testevent-schemas already exists in the region:
  # create_test_event_registry = false

  # GitHub Enterprise Server, or GHE.com:
  # github_url             = "https://github.example.com"
  # github_ca_bundle       = "./corporate-ca.pem"
  # vpc_subnet_ids         = ["subnet-..."]
  # vpc_security_group_ids = ["sg-..."]

  # A bucket managed elsewhere, such as by another instance of this module:
  # manage_bucket = false
}

# To adopt a bucket that already exists instead of creating it. Once the bucket
# is in the state, this does nothing and can stay or go. Its settings are then
# replaced by the module's.
#
# import {
#   to = module.github_backup.aws_s3_bucket.backup[0]
#   id = "my-github-backups"
# }

output "bucket" {
  description = "Where the backups are."
  value       = module.github_backup.bucket
}

output "set_token_commands" {
  description = "Store the GitHub tokens, one command per parameter."
  value       = module.github_backup.set_token_commands
}

output "run_now_commands" {
  description = "Start a backup run immediately, by organization."
  value       = module.github_backup.run_now_commands
}

output "pipelines" {
  description = "Each organization's pipeline."
  value       = module.github_backup.pipelines
}

# This directory is a module. It has no backend and no provider configuration
# of its own: the root configuration that calls it chooses where the state is
# kept, which region to deploy to, and what default tags every resource gets.
# examples/basic is such a root configuration.

terraform {
  required_version = ">= 1.9"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
    archive = {
      source  = "hashicorp/archive"
      version = "~> 2.4"
    }
  }
}

data "aws_caller_identity" "current" {}
data "aws_partition" "current" {}
data "aws_region" "current" {}

locals {
  account_id = data.aws_caller_identity.current.account_id
  partition  = data.aws_partition.current.partition
  region     = data.aws_region.current.region

  # Empty, or ending in "/". The function normalizes it the same way.
  prefix = trim(var.bucket_prefix, "/") == "" ? "" : "${trim(var.bucket_prefix, "/")}/"
}

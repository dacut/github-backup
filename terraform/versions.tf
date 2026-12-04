terraform {
  required_version = ">= 1.7"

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
    archive = {
      source  = "hashicorp/archive"
      version = "~> 2.4"
    }
  }
}

provider "aws" {
  # null: the region from the environment or the AWS profile.
  region = var.region

  default_tags {
    tags = merge({ Project = var.name }, var.tags)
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

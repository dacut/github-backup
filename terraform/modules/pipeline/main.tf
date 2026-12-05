# One backup pipeline: everything needed to back up one GitHub organization or
# account on a schedule.
#
#   EventBridge Scheduler ──▶ Step Functions ──▶ Lambda (plan, then one invocation per task)
#                                   │
#                                   └──▶ no recent success ──▶ the shared SNS topic
#
# The root configuration creates one per entry in var.orgs, and keeps what they
# share (the bucket, the alerts topic, the failure rule, the CA bundle layer and
# the test event registry) to itself.

terraform {
  required_version = ">= 1.7"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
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

  bucket_arn = "arn:${local.partition}:s3:::${var.bucket_name}"
}

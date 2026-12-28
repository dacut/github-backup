# The backup bucket.
#
# With var.manage_bucket (the default) it is created and configured here. A
# bucket that already exists can be adopted instead, with an import block in
# the root configuration (Terraform accepts them only there); see
# examples/basic/main.tf.
#
# Without var.manage_bucket, the bucket is used as it is, and only named in the
# functions' permissions, for a bucket managed elsewhere. Every pipeline, of
# this deployment or another, writes under <prefix><server>/<owner>/, so they
# can share a bucket without overwriting one another.

resource "aws_s3_bucket" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = var.bucket_name

  lifecycle {
    # `terraform destroy` must never take the backups with it.
    prevent_destroy = true
  }
}

# Versioning is what turns "the latest copy" into a backup: every overwrite
# keeps the previous version, so damage upstream (a force-push, a deleted
# issue, a compromised account) cannot silently replace good data with bad.
resource "aws_s3_bucket_versioning" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  versioning_configuration {
    status = "Enabled"
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  # Lifecycle rules act on versions, so versioning has to be on first.
  depends_on = [aws_s3_bucket_versioning.backup]

  rule {
    id     = "expire-old-versions"
    status = "Enabled"

    filter {}

    # Current versions are never expired. Superseded ones are kept for a
    # while, and the most recent few are kept indefinitely.
    noncurrent_version_expiration {
      noncurrent_days           = var.noncurrent_version_retention_days
      newer_noncurrent_versions = var.noncurrent_versions_always_kept > 0 ? var.noncurrent_versions_always_kept : null
    }

    # Parts of large uploads that were interrupted are invisible but billed.
    abort_incomplete_multipart_upload {
      days_after_initiation = 7
    }
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_public_access_block" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_policy" "backup" {
  count  = var.manage_bucket ? 1 : 0
  bucket = aws_s3_bucket.backup[0].id

  depends_on = [aws_s3_bucket_public_access_block.backup]

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Sid       = "DenyInsecureTransport"
      Effect    = "Deny"
      Principal = "*"
      Action    = "s3:*"
      Resource  = [aws_s3_bucket.backup[0].arn, "${aws_s3_bucket.backup[0].arn}/*"]
      Condition = { Bool = { "aws:SecureTransport" = "false" } }
    }]
  })
}

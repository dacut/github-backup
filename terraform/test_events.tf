# Shareable test events for the functions, so that each can be run from the
# Test tab of the Lambda console without typing a payload. Each pipeline
# creates its function's events (modules/pipeline/test_events.tf); this is
# the registry they go in.
#
# The Lambda console keeps shareable test events as schemas in an EventBridge
# schema registry named lambda-testevent-schemas, one schema per function.

# One registry serves every function in the region. Lambda creates it when the
# first shareable test event is saved in the console, and deletes it when the
# last one is removed. Only one deployment per region should create it here.
resource "aws_schemas_registry" "test_events" {
  count = var.test_events && var.create_test_event_registry ? 1 : 0

  name        = "lambda-testevent-schemas"
  description = "Shareable test events of Lambda functions"
}

locals {
  # Taken from the resource when there is one, so that the pipelines' schemas
  # are created after it.
  test_event_registry = try(aws_schemas_registry.test_events[0].name, "lambda-testevent-schemas")
}

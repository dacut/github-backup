# Shareable test events for the function, so that it can be run from the
# Test tab of the Lambda console without typing a payload.
#
#   plan      lists the repositories and the tasks a run would consist of.
#             Writes nothing, so it is the safe way to check the token and
#             the configuration.
#   org       backs up the account-level data (profile, members, teams, ...).
#   git       backs up var.test_event_repo's git data.
#   metadata  backs up var.test_event_repo's issues, pull requests, ...
#
# The Lambda console keeps shareable test events as schemas in an EventBridge
# schema registry named lambda-testevent-schemas, one schema per function
# (_<function name>-schema), each event under components.examples.
#
# Terraform owns this function's schema: events added or edited in the console
# are put back to these on the next apply.

locals {
  test_event_registry = "lambda-testevent-schemas"

  test_events = merge(
    {
      plan = { action = "plan" }
      org  = { action = "backup", part = "org" }
    },
    var.test_event_repo == null ? {} : {
      git      = { action = "backup", part = "git", repo = var.test_event_repo }
      metadata = { action = "backup", part = "metadata", repo = var.test_event_repo }
    },
  )
}

# One registry serves every function in the region. Lambda creates it when the
# first shareable test event is saved in the console, and deletes it when the
# last one is removed. Only one deployment per region should create it here.
resource "aws_schemas_registry" "test_events" {
  count = var.test_events && var.create_test_event_registry ? 1 : 0

  name        = local.test_event_registry
  description = "Shareable test events of Lambda functions"
}

resource "aws_schemas_schema" "test_events" {
  count = var.test_events ? 1 : 0

  registry_name = var.create_test_event_registry ? aws_schemas_registry.test_events[0].name : local.test_event_registry
  name          = "_${aws_lambda_function.backup.function_name}-schema"
  description   = "Test events of the ${aws_lambda_function.backup.function_name} function"
  type          = "OpenApi3"

  content = jsonencode({
    openapi = "3.0.0"
    info    = { version = "1.0.0", title = "Event" }
    paths   = {}
    components = {
      # The invocation payload (src/event.rs).
      schemas = {
        Event = {
          type     = "object"
          required = ["action"]
          properties = {
            action = { type = "string", enum = ["plan", "backup"] }
            part   = { type = "string", enum = ["org", "git", "metadata"] }
            repo   = { type = "string" }
          }
        }
      }
      examples = { for name, event in local.test_events : name => { value = event } }
    }
  })
}

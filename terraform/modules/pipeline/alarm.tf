# No run has fully succeeded lately. This is the alert that matters most: it
# also covers a schedule that stopped firing, which by its nature produces no
# failure to notify about. (Failed runs are caught by a rule in the root
# configuration that covers every pipeline.)

resource "aws_cloudwatch_metric_alarm" "stale" {
  count = var.stale_backup_alarm_days > 0 ? 1 : 0

  alarm_name        = "${var.name}-no-recent-success"
  alarm_description = "No GitHub backup run of ${var.github_org} has fully succeeded in the last ${var.stale_backup_alarm_days} day(s)."

  namespace   = "AWS/States"
  metric_name = "ExecutionsSucceeded"
  dimensions  = { StateMachineArn = aws_sfn_state_machine.backup.arn }

  statistic           = "Sum"
  period              = 86400
  evaluation_periods  = var.stale_backup_alarm_days
  comparison_operator = "LessThanThreshold"
  threshold           = 1

  # No executions at all means no data points, which is exactly the
  # situation this alarm exists for.
  treat_missing_data = "breaching"

  alarm_actions = [var.alerts_topic_arn]
  ok_actions    = [var.alerts_topic_arn]
}

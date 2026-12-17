- Deploy: `--channel telegram` runs on AWS Lambda by webhook. Give `--secret TELEGRAM_BOT_TOKEN` and
  `--secret TELEGRAM_WEBHOOK_SECRET`; the deploy calls Telegram's `setWebhook` with the function URL and the
  secret once the function is up (`telegram_webhook` in the result line), and `graphrt deploy remove` takes
  the webhook away when it still points at that function. Without the webhook secret (long polling) Lambda
  still refuses Telegram. `deploy capabilities` lists `telegram` for `lambda` and `telegram-polling` as refused.

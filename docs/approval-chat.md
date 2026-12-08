# Approvals on WhatsApp and Slack

**Ringkasan.** Sebuah workflow bisa berhenti di titik keputusan (misalnya "bayar invoice ini?"),
mengirim pertanyaan ke orang yang berwenang lewat WhatsApp atau Slack, dan lanjut setelah
orang itu mengetuk tombol *Setuju* atau *Tolak*. Kalau tidak ada yang menjawab sampai batas
waktu, workflow mengambil jalan keluarnya sendiri (misalnya *Tolak*). Tidak perlu kode tambahan:
semuanya ditulis di file YAML.

This page is for the people who own the process, not only the developers. The technical
reference is in [channels.md](channels.md) and [slack-teams.md](slack-teams.md).

## How it works

1. A **`human-input`** step in the workflow asks the question and lists the answers
   (`actions`). The run stops there with the status *paused*. It costs nothing while it waits.
2. The server sends the question to the **approvers** you named, in WhatsApp or Slack, with a
   button for every answer.
3. An approver taps a button. The run continues down the branch of that answer, and the
   next steps can use what was answered.
4. If nobody answers before `expire_after_ms`, the server answers for the step with
   `on_expire` (`reject`, for example), or stops the run. The run then continues on the
   path you drew for that answer.

```yaml
- id: ask
  type: human-input
  prompt: "Bayar invoice {{#start.invoice#}} sebesar Rp{{#start.amount#}}?"
  actions:
    - { id: approve, title: Setuju }
    - { id: reject, title: Tolak }
  expire_after_ms: 14400000        # 4 hours
  on_expire: { action: reject }    # nobody answered: same as "Tolak"
```

A complete example is in [`examples/approval-chat/`](../examples/approval-chat): the workflow,
the file that says who is asked, and a webhook so that the accounting system can start it.

## What you start the server with

```sh
graphrt serve examples/approval-chat/payment-approval.yaml \
  --channels examples/approval-chat/channels.yaml \
  --webhooks examples/approval-chat/webhooks.yaml \
  --expire-approvals --store ./runs --public-url https://agent.example.com
```

- `--store ./runs` keeps waiting runs on disk. If the server restarts, a run that waits is
  still there, and a button tapped after the restart still answers it.
- `--expire-approvals` makes the server carry out `on_expire` when the time limit passes.
  Without it, a run waits until somebody answers.

## Who may answer

Only the numbers or users in `approvers` of the channel. A message or a tap from anybody else
is ignored, and nothing is sent back to them.

Every button answers **one** request. A button of an old message cannot answer a newer
request, a button cannot be used twice, and a button of a request that expired or was answered
somewhere else (the approvals inbox, another approver) says so and changes nothing. Slack and
WhatsApp deliveries are checked with the app's signing secret before anything is read.

## WhatsApp: what the owner has to prepare

The workflow itself needs nothing but WhatsApp's official Cloud API. No new account or number
is created by graphrt. Prepare once:

1. A Meta app with the WhatsApp product and a business phone number (the same as for
   [customer chats](channels.md#whatsapp)). Put the four values in the environment:
   `WHATSAPP_ACCESS_TOKEN`, `WHATSAPP_PHONE_NUMBER_ID`, `WHATSAPP_APP_SECRET`,
   `WHATSAPP_VERIFY_TOKEN`, and point the app's webhook to
   `https://<your address>/v1/channels/whatsapp/webhook`.
2. **One approved message template.** WhatsApp lets a business start a chat only with an
   approved template. Create it in the WhatsApp Manager, category *Utility*:
   - body: `Persetujuan diperlukan: {{1}}`
   - two *quick reply* buttons: `Setuju` and `Tolak` (in the order of your `actions`)

   Then name it in the channels file: `approval_template: { name: persetujuan_pembayaran, language: id }`.
   If your template has one or three buttons, say so with `buttons: 1` or `buttons: 3`.
3. The approvers' numbers in international form without `+` (`6281234567890`).

WhatsApp bills template messages, so the question is sent as a template only when the
approver has not written to the number during the last 24 hours. After they tap or write,
the next question reaches them as plain buttons for the next 24 hours, at no template cost.
An answer that has more than the template's buttons (or a question with a form) is written
in the message as numbered choices, and the approver answers by typing the number.

## Slack: what the owner has to prepare

Follow [Slack step by step](slack-teams.md#slack-step-by-step) (bot token and app token for
Socket Mode, no public address needed) and write the approvers' Slack user ids
(`U07FINANCE`) in `approvers` and `notify`. Interactivity must be on, because the buttons
need it.

## What this does not do

- A step with a form of several fields has no chat form. It waits in the approvals inbox
  (`GET /v1/approvals`, or the monitoring page).
- Typed answers ("1", "2") answer the oldest question still open for that person. When several
  questions wait for one person, they get them one at a time, and the buttons are the safe way
  to answer a specific one.
- A question is shown in the chat only to the people in `approvers` that are also in `notify`
  (or to approvers of a customer channel). Everybody can still answer in the inbox with the API key.

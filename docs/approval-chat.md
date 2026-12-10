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

## Typing an answer instead of tapping

Every question ends with a short **code**, for example `(code a3f2)`. It names that one
request.

- **One request waits for you:** type `1`, `2`, the words of the answer (`approve`), or the
  value asked for. It answers that request, as before.
- **Several requests wait for you:** a plain `1` could mean any of them, so the bot answers
  none and sends you the list with the codes. Write the code first: `a3f2 1`, or `#a3f2 approve`.
  Only the request with that code is answered, and nothing else.
- Only the codes of requests that are still open work. A code of a request that was answered
  or has expired says *already answered*, and changes nothing. A message from somebody who is
  not in `approvers` is ignored.
- After a restart of the server (with `--store`), a code still finds its request on a channel
  that only handles approvals. On a channel that also chats with customers, tap the button of
  the question, which always works.

### Replying to the question

On **WhatsApp** and **Telegram** (the *Reply* of a message) and **Slack** (a reply in the
thread of the question), a reply to the question message of a request is for **that** request. No code is
needed, even when several requests wait for you: reply `2` to the message of the request you
mean.

- A reply to the message of a request that was answered, or has expired, says *already
  answered* and changes nothing. It never falls on another request that waits.
- It works after a restart of the server (with `--store`), also on a channel that talks with
  customers. The server remembers which message asked which request for a week.
- Somebody who is not in `approvers` is ignored, as always. A reply to any other message (a
  confirmation, a message of a customer) is an ordinary message.
- The code stays as the fallback: it works everywhere, also on Teams (a quote in a personal
  chat does not name the message it quotes), and when you forgot to reply to the right
  message.

## Forms with several fields

A `human-input` step can ask for several values:

```yaml
- id: ask
  type: human-input
  prompt: "Klaim biaya baru. Isi datanya ya."
  inputs:
    - { name: amount, label: Jumlah, type: number, required: true }
    - { name: date, label: Tanggal nota, type: date, required: true }
    - name: category
      label: Kategori
      type: select
      options: [{ value: travel, label: Perjalanan }, { value: meals, label: Makan }]
      required: true
    - { name: note, label: Catatan }
  actions:
    - { id: submit, title: Kirim }
    - { id: discard, title: Buang }
```

In the chat the approver gets the question with one button, **Fill in the form** (or the code
and `1`). Then:

1. The bot asks one field at a time: `(1/4) Jumlah (a number)`.
2. A value that does not fit is not accepted, and the bot says why and asks again:
   numbers (`12`, `12.5`, `12,5`), dates (`2026-03-31` or `31/03/2026`, a real day of the
   calendar), a choice (the number or the words), yes or no (`ya`, `tidak`, `yes`, `no`), or
   free text.
3. `skip` leaves an optional field empty (or takes its default). A required field cannot be skipped.
4. When the step has more than one action, the bot asks last which one to take.
5. `cancel` (or `batal`) stops the form. Nothing was sent, the request stays open, and the
   same button starts it again.
6. After the last answer the run continues down the branch of the action, with the values.

Each message of the form is read as an answer of the one person filling it in, and only
`approvers` can start it. The answers are sent in one piece at the end, so the run is
answered once: if somebody answered in the inbox meanwhile, or the time ran out, the bot
says *already answered* and nothing is applied twice.

### A form survives a restart

The answers given so far are kept in the run store (the same `--store`, in a small object of
their own), after every field. If the server restarts or is redeployed in the middle of a
form, the approver just writes the next answer: the bot goes on with the field it was asking,
and the answers already given are still there. Nothing is sent to the run before the form is
complete, and then only once.

- The form lasts as long as the request. When the time limit of the request (`expire_after_ms`)
  has passed, the next message is told *the time for this form has passed*, nothing is sent,
  and what was kept is deleted. A request without a time limit forgets a form nobody touched
  for a week.
- A form of a request that was answered meanwhile (in the inbox, by another approver) is not
  brought back: the next message is told nothing waits.
- `cancel`, a finished form and a finished request delete what was kept. Without `--store` the
  server keeps everything in memory only, and a restart ends the run as well.
- What the approver typed is written to the store only, never to the log of the server. Treat
  the store as you treat the run snapshots: it holds the same kind of data. Only the
  approver who started the form can continue it.

The approvals inbox keeps working for every form. See
[`examples/approval-chat/expense-claim.yaml`](../examples/approval-chat/expense-claim.yaml).

## What this does not do

- Replying to a message is read as "answer this request" on WhatsApp and Slack only. On the other
  channels use the code or the buttons.
- A question is shown in the chat only to the people in `approvers` that are also in `notify`
  (or to approvers of a customer channel). Everybody can still answer in the inbox with the API key.
- Several approvers get the same question. The first valid answer wins, and the others see
  *already answered*.
- A form is for a person who answers for the run, not for the customer of a chat.

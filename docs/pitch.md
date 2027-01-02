# Pitch (Instagram DM CRM)

The Pitch tab in the Studio keeps a list of Instagram people the producer already
talks to in DMs (artists and producers) and the private 1CE links sent to each.
The list lives only on this PC, in `dados/pitch.json`.

## Rules

- A contact is added only after confirming an existing DM conversation
  (`conversa: true`). The app never starts conversations.
- Sending is manual. The app creates a private 1CE share link, copies the
  message and opens `https://ig.me/m/<username>`; the user pastes and sends in
  Instagram, then confirms "Yes, I sent it".
- Only 1CE links are sent. The link is always built as
  `${ONECE_WEB}/shared/<token>`, never from a URL returned by the API.
- Nothing is hard-deleted: contacts are archived (and restored when added
  again), unsent links are marked `discarded` and stay in the file.
- A damaged `pitch.json` is never deleted or reset in silence: the app restores it from its
  copy (`pitch.json.bak`), keeps the damaged file as `pitch.json.damaged-<date>` and shows a
  notice. See [data-safety.md](data-safety.md).

## Data (`v: 1`)

```text
contatos[]  id, ig, nome, tipo artist|producer,
            etapa new|sent|replied|interested|placed|passed,
            nota, loops[{item, titulo}], criado, conversa, arquivado, atualizado,
            igsid (null until the Meta API)
envios[]    id, contato, kind beat|pack, item, titulo, url, mensagem,
            status draft|sent|discarded, canal "manual", criado, aberto,
            enviado, etapa_antes
modelos     beat, pack, loop   ({name}, {title}, {link})
meta        { conectado: false }
```

A draft for the same contact and item reuses its link; a new send after
"sent" creates a new link. Marking a send as sent moves a `new` contact to
`sent` (undo restores it); later stages are left alone.

`loops` lists the user's beats that use that producer's loop; the
"Loop owners to send" panel suggests those not sent yet.

## Loops already sent (T246)

Every answer with the contacts says, for each loop, `mandado` (true or false) and
`mandado_por`, in this order:

- `beat`: a send of that beat to that contact is marked as sent.
- `pack`: a pack marked as sent to that contact has the beat in it.
- `marcado`: the user marked it by hand.
- `null`: not sent.

These two fields are never saved. `POST /api/pitch/loop`
`{contato, item, acao: "mandado"|"desfazer"}` writes or removes only the mark made
by hand (`marcado`, the time, inside the loop in `pitch.json`) and returns the same
as `GET /api/pitch`. It creates no link, opens nothing and changes no stage. It
refuses an archived contact (400) and a beat that is not in the contact's loops
(404). Saving the contact keeps the mark and ignores any mark sent by the page.

What is inside a pack comes from `GET /api/library/files/pack-tracks/<pack>`, only
for packs sent to active contacts that still have a loop not sent. It is read in the
background when the Studio starts, when Pitch opens and when an Inbox read ends, at
most once every 5 minutes per pack, and kept in `dados/pitch-packs.json` (ids only).
When 1CE does not answer, the last known content stays in use and nothing is shown.
Only a change made by the user (marking a pack as sent, editing the loops) waits for
a pack that was never read, for 2 seconds at most.

## 1CE

- `GET /api/library/files/items` lists beats and packs (cached 60 s).
- `POST /api/public/share/{beat|pack}/{id}` returns `{token}` (each call is a
  new link, so every person gets their own). Songs use `beat`. It works with an
  API key, and with the Desktop sign-in once 1CE ships tofdidthat/1ce-v2#211;
  before that the sign-in gets `desktop_route_forbidden` and the tab says that
  1CE does not let the desktop app do this yet.
- `POST /api/sharing/links/opens` with `{tokens}` (1 to 100) returns opens,
  plays and downloads per link (the owner's own visits do not count). The tab
  asks for the 300 most recent links that are not discarded, at most once a minute,
  and shows "opened N times" on each link and an "Opened" tag on the contact.
  Without the route (404 or 403) the numbers are simply not shown.
- Link settings (on/off, password, downloads, comments) are per beat or pack on
  the 1CE web, so they apply to every link of that item. A link turned off
  there shows as "link turned off on 1CE".

## Instagram conversations (read only, T191)

- `GET /api/pitch/ig`, `/api/pitch/ig/conversas?after=` and
  `/api/pitch/ig/conversa?id=` pass through 1CE's `/api/instagram/inbox/*`
  (shape in tofdidthat/1ce-v2 `docs/instagram-integration.md`).
- They need the Desktop sign-in; a 1CE key gets `sign_in_required`.
- Errors are `{erro, codigo}`; the screen decides by `codigo`.
- Messages are never written to `dados/`. Message text comes from other people:
  show it as plain text. Media links expire.
- Screen: the Contacts | Inbox switch only shows when `available` is true. That
  answer is kept as `studio-pt-inbox` (a flag, no messages), so being offline
  does not hide it. There is no reply field.
- Screen, while Instagram still has to be connected (T197): Contacts shows the
  invitation next to the switch and Inbox shows it as a card in place of the list,
  with Connect Instagram, Allow messages or Connect again, from `connected`,
  `messagesGranted` and `expired`. Nothing is imported or listed until then. The
  page asks `fluxo` every 2 seconds only while a window is open, also from another
  screen, and the Inbox loads by itself when it ends well. The website has no notice.
- Messages stay in the memory of the page and are cleared when the account can no
  longer read them. No polling: the list reloads when the tab opens (at most once
  a minute) or with Refresh.
- Conversations with a saved contact carry a "Contact" tag. "Open chat" goes
  through `POST /api/pitch/abrir`: `{contato}` for contacts, `{ig}` for others.
  When the server refuses `{ig}`, the page copies the `ig.me` link instead.
- Unsupported messages, blank ones and media without a link show a quiet
  "Open in Instagram to see this".

## Connecting Instagram from Pitch (T196)

- `POST /api/pitch/ig/conectar` asks 1CE for a sign-in link and opens it in the
  default browser. That browser must be signed in to the same 1CE account. Meta
  returns to 1CE, and 1CE returns to `GET /instagram` here with a one-time state
  and a result, never a code or a token (`studio/ig_conta.py`).
- `GET /api/pitch/ig/fluxo`: `{st: null}`, `{st: "pending", ate}`,
  `{st: "connected", mensagens}`, `{st: "cancelled"|"expired", msg}` or
  `{st: "error", codigo, msg}`. A result is given once, then `null`.
- `POST /api/pitch/ig/reabrir` starts a new window, because 1CE's link opens only
  once; `POST /api/pitch/ig/cancelar` forgets the current one. If the person still
  finishes in the browser after that, Instagram is connected all the same.
- Errors are `{erro, codigo}`: `sign_in_required`, `instagram_messages_unavailable`,
  `instagram_not_configured`, `instagram_rate_limited`.
- With `mensagens: true` the read of the Inbox below starts by itself.
- `GET /api/pitch/ig` also has `expired`: connected before, needs to connect again.

## Contacts from the Inbox (T193)

- `POST /api/pitch/ig/importar` starts a background read of the conversations and
  returns the state; `GET` on the same path returns it:
  `{st: "parado"|"lendo"|"ok"|"erro", lidas, links, novos, fim, erro, codigo}`.
  Safe to call each time Pitch opens: it does nothing while one is running or
  within 10 minutes of a good one. `{agora: true}` skips the 10 minutes.
- It also starts by itself right after a 1CE sign-in. Newest conversations come
  first and each person is saved at once, so recent contacts show up early.
- Anyone the owner sent a `1ce.lol/shared/...` or `1ce.lol/u/...` link becomes a
  contact (`origem: "inbox"`, type artist, stage `replied` if they wrote after the
  last link, else `sent`). Each link becomes a send with `canal: "inbox"`. `item`
  is null when 1CE does not know the link.
- Existing contacts only gain missing sends, and `new` moves to `sent`. A draft
  found in the chat is marked as sent once. Archived contacts stay as they are.
- `dados/pitch-inbox.json` keeps hashed conversation ids and their last update, so
  later runs read only what changed. No message text is stored.
- Meta shows only the 20 newest messages of a conversation: older links are missed.
- Screen: when Pitch opens on an account with the Inbox, the page calls the `POST`
  (at most once a minute), then the `GET` every 3 seconds while `st` is `lendo` and
  Pitch is open. It reloads `/api/pitch` when `links` or `novos` change and at the
  end, without touching the search, the note being typed or the focused button.
- The progress sits next to Contacts | Inbox. Each finished read announces its new
  contacts once; `studio-pt-imp` keeps only the time of the last one announced.
- Imported contacts show "From Inbox". Type is a one click switch on the contact.

## Pictures (T194)

- `GET /api/pitch/itens`: each beat and pack has `capa`, an image address with the
  same rules as the website: `/api/pitch/capa?f=<file id>` for an uploaded cover,
  or the public `https://1ce.lol/share-cards/<template>-<color>.jpg` (1200x630,
  the disc or sleeve is centred, so a square crop works).
- `GET /api/pitch/fotos` returns `{faltam, fotos: {<username>: "/api/pitch/foto?p=..."}}`
  and starts fetching what is missing for contacts, in the background, at the same
  pace as the Inbox import. Opening the Inbox list queues the people in it too.
- 1CE's `/api/instagram/inbox/people/:id` gives the photo link. Meta only shows the
  photo of someone who already wrote to the account; everyone else keeps the letters.
- Meta's links expire, so the image is kept in `dados/pitch-fotos` on this PC and
  refreshed after 7 days. After an error it waits 10 minutes.
- Screen: use the picture when there is one, and the icon or letters when there is
  none or it fails to load.

## Beats by e-mail (T205)

- Sends loose beats or packs from the user's own Gmail. `studio/pitch_email.py`
  only passes the request on: 1CE builds the e-mail, sends it and keeps the Google
  permission (send only). No code, token or message is stored on this PC. It needs
  the 1CE sign-in; API keys are refused.
- MP3 files only, never a ZIP or a WAV. Above 20 MB for the whole e-mail, 1CE
  sends one download link per track instead (`mode: "links"`).
- `GET /api/pitch/email`: `{available, reason, connected, account, suggested,
  limits, remainingToday}`. When `available` is false, `reason` is `sign_in` or
  `not_ready` and `limits` is null.
- `POST /api/pitch/email/conectar` opens Google in the default browser, on the
  account 1CE suggests or, with `{outra: true}`, on one the person picks there.
  `GET .../fluxo` answers like the Instagram one above, and a result is given once.
  `POST .../reabrir` asks for a new link, because 1CE's opens only once.
  `POST .../cancelar` and `POST .../desconectar` take no fields.
- `POST /api/pitch/email/revisar` `{items, to}` returns what would go out and a
  `revision`. It sends nothing. `status: "preparing"` means an MP3 is still being
  made: ask again.
- `POST /api/pitch/email/enviar` `{id, items, to, subject, message, revision,
  repeat}` sends only what was reviewed: if something changed, `review_changed`.
  `id` is a UUID made by the page: the same one never sends twice. The same track
  to the same address within 30 days is `already_sent` unless `repeat` is true.
- `GET .../envio?id=` and `GET .../envios` show each address as `queued`,
  `sending`, `sent`, `failed` or `unknown`. `unknown` means the connection fell
  after the message left, so it may have arrived.
- `POST .../repetir` `{id, emails, confirm}` tries failed addresses again. An
  `unknown` one needs `confirm: true`.
- Errors are `{erro, codigo}`. For `email_*`, `gmail_*`, `review_changed` and
  `already_sent` the text is 1CE's own, because it names the address or the limit.

## Meta API later

Sending through the official Instagram Messaging API can be added without
changing the data: a webhook fills `igsid` and the last message time (the 24 h
reply window), and sends made by the app use `canal: "meta"`. Unofficial bots or
automation are out of scope.

## Tests

`python -I tests/studio_pitch_test.py` runs the Studio on port 8899 with a
temporary data folder and a fake 1CE on 127.0.0.1. No real links, DMs or keys
are used. `python -I tests/studio_pitch_email_test.py` does the same for the
e-mail routes on port 8898, and sends no e-mail.

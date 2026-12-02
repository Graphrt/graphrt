- `graphrt collab`: the invite page (`<public_url>/join#<code>`) joins in the
  browser. It shows the workspace and role, signs in with the server's
  identity provider and redeems the invite as Desktop does, then signs the
  browser out again. The code stays in the URL fragment. With
  `?return_to=<url>` it offers a way back to the app once joined: the address
  must be one of the new `auth.web_clients[].return_urls`, matched exactly.
  Desktop instructions stay on the page, and are the only way on a server
  without an identity provider.

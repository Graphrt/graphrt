- `http-request`: a request that connects and then gets no answer fails with the error kind
  `timeout_no_response` and a clear message ("koneksi terbentuk tetapi situs tidak menjawab dalam N detik,
  kemungkinan situs memblokir alamat server ini") instead of "error sending request: client error
  (SendRequest): connection error: Connection timed out (os error 110)". The other network failures get
  their own kind and message as well: `dns`, `connection_refused` and `connect_timeout` (these three were
  `connection`; `connection` stays for any other connect failure), and `timeout` for a body that stops
  arriving. Every message keeps the original technical error after `Detail teknis:`. A workflow that
  matched the text of these errors, or `connection`, in an `on error` branch must match the new kinds.

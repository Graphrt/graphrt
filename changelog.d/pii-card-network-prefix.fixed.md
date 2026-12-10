- `pii_guard`: a number is a card only when a card network can have issued it (first digit 2
  to 6, 13 digits only for Visa, 14 and 15 only for Diners and American Express). Order numbers
  of 16 to 18 digits that start with 1 and Indonesian mobile numbers written `628...` no longer
  count as card numbers when they pass the Luhn check (one in ten does), so a table of orders is
  not stopped, and such a phone number is reported as a phone.

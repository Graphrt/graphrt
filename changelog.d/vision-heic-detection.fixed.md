- Files: a HEIC, HEIF or AVIF file is recognised as an image from its first
  bytes (`image/heic`, `image/heif`, `image/avif`) in every build, so a phone
  photo uploaded to the workspace (`PUT /v1/files/content`) is recorded as an
  image instead of `application/octet-stream`. A build with `image-heic` sends
  it to the model as a JPEG; any other build fails the vision node with a
  message that says to convert it, instead of calling the model without the
  photo.

- Cloud Run: retiring an old version drops its traffic tag. The update mask was
  glued to another query parameter, so Cloud Run ignored it and the gateway
  logged a retirement that had not happened. Found on a real project.

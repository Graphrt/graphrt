- Gemini on Vertex AI: with `GOOGLE_GENAI_USE_VERTEXAI=true` and `GOOGLE_CLOUD_PROJECT` (`GOOGLE_CLOUD_LOCATION`,
  default `global`), the `gemini` provider of `graphrt run` and `graphrt serve` and `--image-model gemini/...` call
  Vertex AI in that Google Cloud project, signed in with Google credentials (an access token in
  `GOOGLE_OAUTH_ACCESS_TOKEN`, `GOOGLE_APPLICATION_CREDENTIALS`, `gcloud auth application-default login`, or the
  metadata server) instead of an API key. Workflows do not change: the provider and the model names stay the same. A
  knowledge config embeds through Vertex AI with an embedder of `type: vertex` (`graphrt_rag::VertexEmbedder`), and
  `graphrt_image::GeminiImages::vertex` is the image generator for other hosts. See docs/providers.md.

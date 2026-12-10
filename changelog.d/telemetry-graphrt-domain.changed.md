- Release binaries, the Homebrew formula and the container image report opt-in telemetry to
  `https://telemetry.graphrt.com/v1/report`. The former address
  (`graphrt-telemetry.bimapangestu280.workers.dev`) of releases 0.3.2 to 0.14.0 is switched off: those releases
  send nothing any more, without an error, until they are upgraded or `GRAPHRT_TELEMETRY_URL` is set at run time.

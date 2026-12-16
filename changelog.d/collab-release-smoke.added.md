- Release: after the new image is deployed to collab.graphrt.com, the release
  runs the smoke test of the live server (`deploy/collab/hosted/smoke.sh`) and
  puts the previous image back when it fails. The smoke test deletes the
  workspaces it makes.

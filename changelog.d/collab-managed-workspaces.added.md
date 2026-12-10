- `graphrt collab serve`: a web app (`auth.web_clients`) can delete the
  workspaces it manages with no person signed in, for an app that removes a
  team (`DELETE /v1/managed/workspaces/{ws}` with the client's id and secret as
  `Authorization: Basic`). A client deletes only a workspace an owner put under
  it (`PUT /v1/workspaces/{ws}/manager`, taken back with `DELETE`) or one named
  in its `adopted_workspaces` in the config, never another one. `managed_by`
  in a workspace's details names the client.

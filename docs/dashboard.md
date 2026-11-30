# The web dashboard (`paseka-api`)

`paseka-api.service` serves the dashboard on `api.listen`, loopback `127.0.0.1:8760` by default
(ADR-0130). Sign in with a one-time link, valid ten minutes, printed by the account that runs it:

```sh
systemctl --user enable --now paseka-api.service
paseka-api login          # prints http://127.0.0.1:8760/#/login/<token>
```

From another machine, open an SSH tunnel first (`ssh -L 8760:127.0.0.1:8760 <server>`) and open
the link there. A public address is the owner's choice: a reverse proxy with TLS in front and
`api.url` set to its address, which the link then uses. The session cookie lasts 30 days.

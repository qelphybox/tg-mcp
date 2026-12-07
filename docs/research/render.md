# Render: Blueprint, Deploy button and edge behaviour for tg-mcp

Date: 2026-12-07. Sources: Render's own documentation, fetched as Markdown from `render.com/docs/*.md` (the same pages as `render.com/docs/*`), plus Render-authored articles under `render.com/articles/` where the docs are silent. Render's community forum (`community.render.com`, now `render.discourse.group`) could not be reached from the research session, so no staff forum posts are cited. Quotes are verbatim; links point to the HTML page.

Context: `ghcr.io/qelphybox/tg-mcp:latest`, a public prebuilt image. It listens on `$PORT`, takes its URL from `RENDER_EXTERNAL_HOSTNAME`, has health endpoint `/healthz`, keeps SQLite at `/data/tg-mcp.db`, must run as exactly one instance, sends `text/event-stream` responses that stay open for minutes, and serves downloads of up to about 20 MB.

## Answers

1. **Blueprint.** Use `type: web`, `runtime: image` and `image.url`. A disk needs a paid plan: the Free plan cannot have one. The smallest paid web plan is `0.5c-512mb` (legacy name `starter`), which is also what Render uses when `plan` is omitted. `disk` takes `name`, `mountPath` and `sizeGB` (default 10). The docs give no minimum size. A disk limits the service to one instance and turns off zero-downtime deploys. `numInstances` defaults to 1. Autoscaling happens only with a `scaling` block, and it needs a Pro workspace. `region` defaults to `oregon` and can't be changed after creation. `autoDeployTrigger` has no effect for image services. `sync: false` prompts for a value, but only when the Blueprint is first created. The docs don't say whether the prompt can be left blank.
2. **Deploy button.** Link to `https://render.com/deploy?repo=https://github.com/qelphybox/tg-mcp` with the image `https://render.com/images/deploy-to-render-button.svg`. The button deploys the `render.yaml` in the repo, which Render looks for at the repo root by default. The repo must be reachable, and public repos work as-is. The Blueprint spec supports `runtime: image`, so the button can create an image-backed service. The docs have no example of exactly that combination.
3. **Environment variables.** Render sets `RENDER_EXTERNAL_HOSTNAME` (`myapp.onrender.com`) and `RENDER_EXTERNAL_URL` (`https://myapp.onrender.com`) for every web service, Docker included. The docs say `PORT` defaults to `10000` "for all Render web services". The Default Environment Variables page lists `PORT` under *optional* variables that you set yourself, not under the variables Render sets. Whether `PORT` is present in an image container's environment when it isn't set is therefore not stated outright. The safe fix is to set `PORT=10000` in the Blueprint.
4. **X-Forwarded-For: do not enable `TG_MCP_TRUST_FORWARDED_FOR=1` on Render.** The docs do not say how Render builds `X-Forwarded-For`. They don't say whether it strips a value sent by the client, or whether the right-most entry is the client's TCP address. Render's articles say traffic passes through **Cloudflare and Render's load balancers**. With two proxy hops, the right-most entry may be a Cloudflare or Render proxy address rather than the client. In that case every client would share the proxies' rate-limit buckets. One Render article reports that Render *appended* the visitor IP and also sent `True-Client-Ip` and `CF-Connecting-Ip`. That test was of a static-site rewrite to an outside origin, not of a web service. The same article warns that "copying an incoming header does not validate it". Render's own DDoS article keys rate limits on the *left-most* entry, which the client controls. There is no documented guarantee to rely on. Leave the variable unset (0) in `render.yaml`.
   - The cost: without it, tg-mcp sees Render's proxy as the peer, so every per-IP limit counts proxy addresses instead of clients. Measured on a live service (2026-12-07): `/register` (burst 5) let 23 requests through before answering 429, so the app saw about 4 proxy addresses, each its own bucket. The response headers were `server: cloudflare`, `cf-ray` and `x-render-origin-server: Render`, which confirms Cloudflare in front of Render. For a one-person self-hosted instance that is acceptable.
   - To turn the variable on later, first test a live Render service: send a forged `X-Forwarded-For` and compare what reaches the app with the real client address.
5. **Streaming and timeouts.** The docs say nothing about response buffering, SSE or `text/event-stream`, an HTTP request timeout, an idle timeout or a response-size limit. Render's articles, not the docs, say web services "allow request timeouts of up to 100 minutes". The WebSocket doc says Render imposes no fixed timeout on WebSocket connections and that they close when the instance is replaced. Edge caching is opt-in and applies only to GET/HEAD responses of chosen file types, so it doesn't affect SSE. Treat buffering of SSE as unverified until a live test.
6. **Health checks.** `healthCheckPath: /healthz` turns on HTTP checks: a 2xx or 3xx within 5 seconds passes. Render sets `Host` to a verified custom domain or else to the `onrender.com` host. A new deploy gets traffic only once it passes, and is cancelled after 15 minutes. A running instance stops getting traffic after 15 seconds of failures and is restarted after 60 seconds. With a disk, Render stops the old instance before starting the new one, so every deploy has a few seconds of downtime and drops open SSE streams. The shutdown delay is fixed at 30 seconds (SIGTERM, then SIGKILL) and can't be changed when a disk is attached.
7. **Free plan.** Free web services spin down after 15 minutes without inbound traffic and take about a minute to spin back up. They can't have a persistent disk, scale beyond one instance or use edge caching. SQLite on a Free service is lost on every redeploy, restart or spin-down. The Blueprint must use a paid plan.

### The Blueprint

The repo's [`render.yaml`](../../render.yaml) follows these answers. It validates against Render's own schema (`https://render.com/schema/render.yaml.json`, JSON Schema 2020-12), which also rejects an unknown key, an unknown `plan` and `sizeGB: 0` (the schema's minimum is 1). It leaves out `TG_MCP_DB_PATH` (the image already sets `/data/tg-mcp.db`) and `TG_MCP_TRUST_FORWARDED_FOR` (unset is off; see Q4).

Not included: `autoDeployTrigger` has no effect on image services, and `maxShutdownDelaySeconds` can't be changed when a disk is attached. Leave out `sync: false` entries unless a value really must be supplied. They are prompted only once, and whether they can be left blank is undocumented. `TG_MCP_API_ID`/`TG_MCP_API_HASH` aren't needed with the official image.

Open risk, not covered by the docs: the image runs as `nonroot` (uid 65532), and Render's docs don't say who owns a freshly mounted disk. If `/data` on the Render disk is owned by root, SQLite cannot create the database. Check this on the first real deploy. Reproduced locally with the 0.3.0 image: a root-owned `0755` directory bind-mounted at `/data` makes the server exit at startup with `opening the database at /data/tg-mcp.db … unable to open database file` (SQLite code 14). A Docker named volume doesn't show it, because Docker copies the image's `/data` ownership into a new volume. `render.com/llms-full.txt` has nothing on disk ownership, non-root users or `chown`.

## Details

### 1. Blueprint spec

Source: [Blueprint YAML Reference](https://render.com/docs/blueprint-spec).

- File location: "By default, this file has the name `render.yaml` and resides in your Git repository's root directory (you can customize this during setup)."
- `runtime`: "`image` for services that pull a prebuilt image from a registry".
- `image`: "Details for the Docker image to pull from a registry." Format `image: url: docker.io/my-name/my-image:latest`, and "Provide `creds` only if you're pulling a private image."
- `plan`: "The service's compute plan, such as `free` or `1c-2g`." Web service IDs: `free` (0.1 CPU / 512 MB), `0.5c-512mb`, `1c-2g`, `2c-4g`, … `12c-96g`. "Render uses `0.5c-512mb` for a new web service, private service, background worker, or cron job." Legacy names, from [Compute Plans](https://render.com/docs/compute-plans): `0.5c-512mb` has the legacy name `starter`, and "The legacy plan names `starter` and `standard` both alias to `flex`."
- Disk and plan: [Persistent Disks](https://render.com/docs/disks): "You can attach a persistent disk to a paid Render web service, private service, or background worker." [Free](https://render.com/docs/free): "Paid services can preserve local filesystem changes by attaching a persistent disk, but Free web services cannot."
- `disk`: "`name: app-data # Required field`", "`mountPath: /opt/data # Required field`", "`sizeGB: 5 # Default: 10`". "You can _increase_ the `sizeGB` of an existing disk, but you can't reduce it." No minimum size is documented. Pricing is "$0.25 per GB per month" ([Pricing](https://render.com/pricing)).
- Disallowed mount paths ([Persistent Disks](https://render.com/docs/disks)): `/`, `/opt`, `/opt/render`, `/opt/render/project`, `/opt/render/project/src`, `/home`, `/home/render`, `/etc`, `/etc/secrets`. `/data` is allowed.
- `healthCheckPath`: "Web services only. The path of the service's health check endpoint. This value always starts with a `/` character."
- `numInstances`: "For a manually scaled service, the number of instances to scale the service to." "Render uses `1` for a new service." "This value has no effect for services with autoscaling enabled."
- `scaling`: "For an autoscaled service, configuration details for the service's autoscaling behavior." Notes: "You can't scale a service with an attached persistent disk." "Autoscaling requires a *Pro* workspace or higher." "If you add an existing service to a Blueprint, that service retains any existing autoscaling settings unless you add the `scaling` field in your Blueprint."
- `region`: "`oregon` (default for non-workflow services)", `ohio`, `virginia`, `frankfurt`, `singapore`. "You can't modify this value after creation."
- `autoDeployTrigger` (which replaces `autoDeploy`): "This field has no effect for services that deploy a prebuilt Docker image." [Deploy a Prebuilt Docker Image](https://render.com/docs/deploying-an-image): "Image-backed services do _not_ automatically redeploy whenever a new image is associated with their assigned tag (e.g., `latest`)." The page lists manual deploy ("Deploy latest reference") and the deploy hook (optionally with `imgURL`) as the ways to redeploy.
- `envVars` and `sync: false`: "Prompts for a value in the Render Dashboard on creation (useful for secrets)". From the "Prompting for secret values" section: "During the initial Blueprint creation flow in the Render Dashboard, you're prompted to provide a value for each environment variable with `sync: false`". "Render prompts you for these values _only during the initial Blueprint creation_." "When you update an existing Blueprint, Render _ignores_ any environment variables with `sync: false`." "You can't apply `sync: false` to environment variables defined in an environment group." [Render Blueprints](https://render.com/docs/infrastructure-as-code): "Render accepts values for `sync: false` variables only when it first creates a service." **Neither page says whether a `sync: false` value is required or can be left blank.**
- Env var preservation: "Render _preserves_ existing environment variables, even if you omit them from the Blueprint file."
- A disk pins the service to one instance and causes downtime on deploys. [Persistent Disks](https://render.com/docs/disks): "A persistent disk is accessible by only a single service instance, and only at runtime." "You can't scale a service to multiple instances if it has a disk attached." "Adding a disk to a service prevents zero-downtime deploys." "When you redeploy your service, Render stops the existing instance _before_ bringing up the new instance. This instance swap takes a few seconds, during which _your service is unavailable_." "You can't change the shutdown delay for a service with a persistent disk." [Deploys](https://render.com/docs/deploys): "All service types redeploy with zero downtime, unless they attach a persistent disk."
- Disk snapshots ([Persistent Disks](https://render.com/docs/disks)): "Render automatically creates a snapshot of your persistent disk once every 24 hours." "Snapshots are stored in the same region as your service and are available for seven days after creation."

### 2. Deploy to Render button

Source: [Deploy to Render Button](https://render.com/docs/deploy-to-render).

- Step 1: "Create a `render.yaml` file describing the services you want to deploy from your repository." [Render Blueprints](https://render.com/docs/infrastructure-as-code): "By default, Render looks for `render.yaml` at your repo's root, but you can use any file path." The button page offers no way to point at another path, so keep the file at the root.
- Access: "Public repos are supported out of the box."
- Markdown: `[![Deploy to Render](https://render.com/images/deploy-to-render-button.svg)](https://render.com/deploy)`
- Repo parameter: "It's strongly recommended that you append a `repo` query string parameter to the button's target URL." "Set the value of `repo` to the full `https://` URL for your Git repo." Example: `https://render.com/deploy?repo=https://github.com/render-examples/mattermost`.
- Branch: "You can deploy a different branch by appending `/tree/branch_name` to the end of the `repo` query parameter."
- Auto-deploy: "it is strongly advised to set `autoDeployTrigger: off` via the `render.yaml` Blueprint Spec." That advice is for Git-built services. For `runtime: image` the field "has no effect" (see above), so pushes to this repo never redeploy anyone's instance.
- Image services in a Blueprint: the spec lists `runtime: image` and the `image` field without restriction for web services, and the button deploys "via a `render.yaml` Blueprint Spec". No page shows the button with an image service specifically.

For tg-mcp:

```markdown
[![Deploy to Render](https://render.com/images/deploy-to-render-button.svg)](https://render.com/deploy?repo=https://github.com/qelphybox/tg-mcp)
```

### 3. Environment variables

Source: [Default Environment Variables](https://render.com/docs/environment-variables).

- `RENDER_EXTERNAL_HOSTNAME`: "For a web service or static site, this is the service's `onrender.com` hostname (such as `myapp.onrender.com`)."
- `RENDER_EXTERNAL_URL`: "For a web service or static site, this is the service's full `onrender.com` URL (such as `https://myapp.onrender.com`)."
- Docker: "Render does not provide additional environment variables on top of what's listed under All runtimes." Image services therefore get the two variables above.
- `PORT` is listed under "Optional environment variables", described as "You can set these environment variables to modify the default behavior for your services." The entry itself: "For web services, specify the port that your HTTP server binds to. The default port is `10000`."
- [Web Services](https://render.com/docs/web-services): "*The default value of `PORT` is `10000` for all Render web services.* You can override this value by setting the environment variable". "If you bind your HTTP server to a different port, Render is _usually_ able to detect and use it." "Render forwards inbound traffic to only _one_ HTTP port per web service."

These two pages leave unclear whether `PORT` is actually injected when it isn't set. tg-mcp falls back to 8080 without `PORT`, and Render would "usually" detect that port. Setting `PORT: "10000"` in the Blueprint removes the doubt.

### 4. X-Forwarded-For and client IP

**The Render docs say nothing on this.** Searching every page in `render.com/llms-full.txt` (the whole documentation set) finds no `X-Forwarded-For`, `True-Client-IP` or `CF-Connecting-IP` in any web-service context. The only hit is `FORWARDED_ALLOW_IPS = *`, a default for the Python runtime ([Default Environment Variables](https://render.com/docs/environment-variables)). That setting tells Gunicorn and Uvicorn to trust forwarded headers from any peer. It shows that Render expects apps to use these headers, but it says nothing about how they are built.

What Render does say:

- [Web Services](https://render.com/docs/web-services): "Render's load balancer terminates SSL for inbound HTTPS requests, then forwards those requests to your web service over HTTP." Also: "Render forwards inbound requests to your web service at this port (it is not _directly_ reachable via the public internet)."
- [DDoS Protection](https://render.com/docs/ddos-protection): "We're using Cloudflare's industry-leading DDoS protection infrastructure behind the scenes".
- [How Render handles DDoS attacks](https://render.com/articles/how-render-handles-ddos-attacks) (article, not docs): "Because traffic passes through Cloudflare and Render's load balancers, your app sees the proxy's IP by default. To get the real client IP, read the `x-forwarded-for` header." Its Express example keys on the **left-most** entry: "`keyGenerator: (req) => req.headers['x-forwarded-for']?.split(',')[0] || req.ip`". A client can forge that entry under any append-style proxy. The FAQ adds: "Configure your web framework to trust the proxy (for example, `app.set('trust proxy', 1)` in Express)." That setting trusts exactly one hop, yet the same text names two proxy layers.
- [How to proxy analytics through your own domain](https://render.com/articles/how-to-proxy-analytics-through-your-own-domain) (article, a test of a **static-site rewrite** to an outside origin): "Render appended the visitor IP to `X-Forwarded-For` and also sent it in `True-Client-Ip` and `CF-Connecting-Ip`." On trust it says: "It assumes your trusted ingress has already sanitized `X-Forwarded-For`. Confirm that behavior for your deployment; copying an incoming header does not validate it. If the ingress appends to a caller-supplied chain, resolve the visitor IP using the known trusted proxies before forwarding it."
- A community thread found by search but not fetchable from this session reports that Render's proxy keeps client-supplied entries and appends its own proxy address. The author is not identified as Render staff. If that is accurate, the right-most entry is a Render or Cloudflare proxy address, not the client.

Verdict: `TG_MCP_TRUST_FORWARDED_FOR=1` needs two guarantees. The proxy must always set or append the right-most entry, and that entry must be the client's own TCP address. Render documents neither. The fragments above suggest a client-supplied chain is kept and appended to, possibly through two proxy hops. That gives two failure modes:

- If the right-most entry is a proxy address, all clients share one bucket. This fails safe but is no better than leaving the variable off.
- If a hop passes the client's own value through untouched, clients can choose their own IP.

`True-Client-Ip`/`CF-Connecting-Ip` might be what Cloudflare sets, but Render doesn't document them for web services, and tg-mcp doesn't read them. Keep the variable at 0 on Render. Consider an empirical check on a live service.

### 5. Streaming, timeouts, sizes

- **Docs:** no statement on buffering, SSE, `text/event-stream`, request or idle timeouts, or response-size limits for web services.
- [WebSockets on Render](https://render.com/docs/websocket): "Render doesn't impose a fixed timeout for WebSocket connections, but they close automatically when the instance is replaced (for example, during a deploy)."
- Articles: [FastAPI Production Best Practices](https://render.com/articles/fastapi-production-best-practices): "Render web services allow request timeouts of up to 100 minutes". [When to migrate from Railway to Render](https://render.com/articles/when-to-migrate-from-railway-to-render-and-when-not-to): "Render web services allow HTTP responses to take up to 100 minutes." [Serverless vs. Unified Platforms](https://render.com/articles/serverless-vs-unified-genai-backends): "*100-minute request timeout*".
- [Edge Caching for Web Services](https://render.com/docs/web-service-caching): caching is opt-in ("With edge caching enabled…") and applies only when "The originating request *must* use the `GET` or `HEAD` HTTP method" and "The requested resource *must* have a cacheable file type based on your settings". It is unavailable on Free and off unless enabled, so it doesn't touch SSE or `/media`.
- [Web Services](https://render.com/docs/web-services) lists "HTTP/2" and "Brotli compression" among web service features. Whether compression is applied to `text/event-stream`, and so buffers it, is undocumented.

### 6. Health checks and deploys

Source: [Health Checks](https://render.com/docs/health-checks).

- "By default, health checks are TCP socket probes to one of your service's open ports." "Web services can receive health checks as HTTP GET requests to a path you specify".
- "To indicate a healthy instance, your endpoint can respond with any `2xx` or `3xx` status code." "Render considers a check successful if the instance responds with a `2xx` or `3xx` status code within five seconds."
- Host: "If your service has any verified custom domains, Render sets one of those domains as the value of the `Host` header for all HTTP health checks. Otherwise, Render uses the service's `onrender.com` subdomain." This matters for tg-mcp's Host-header validation. If a custom domain is added but `TG_MCP_PUBLIC_URL` still names `onrender.com`, `/healthz` would receive the other host. Whether that fails depends on whether `/healthz` validates `Host`.
- New deploy: "Whenever _all_ of the new instances are passing their health checks _at the same time_, Render considers the deploy successful and starts routing traffic to the new instances." "If this condition is not met within 15 minutes, Render cancels the deploy".
- Running: "If a running service instance fails consecutive health checks for 15 seconds, Render temporarily stops routing traffic to it". "If an instance fails consecutive health checks for 60 seconds, Render automatically restarts the instance".
- With a disk there is no overlap. The old instance is stopped first (see §1), so health checks gate only when the new instance gets traffic, not whether the old one keeps it.
- [Deploys](https://render.com/docs/deploys): "Render triggers a shutdown of the _current_ instance by sending your application a `SIGTERM` signal." "If your service is still running after its configured *shutdown delay* (default 30 seconds), Render sends your application a `SIGKILL` signal." "You can't customize the shutdown delay for a service with a persistent disk."

### 7. Free plan

Source: [Deploy for Free](https://render.com/docs/free).

- "Render *spins down* a Free web service that goes 15 minutes without receiving any inbound traffic. This includes both HTTP requests and WebSocket messages from existing connections."
- "A Free web service spins back _up_ whenever it next receives an HTTP request or new WebSocket connection. This process takes about one minute."
- "any changes to your web service's filesystem (uploaded images, local SQLite databases, etc.) are _lost_ every time the service redeploys, restarts, or spins down."
- "Free web services don't support the following features of paid compute plans: Scaling beyond a single instance, Persistent disks, Edge caching, Running one-off jobs".
- "Render grants *750 Free instance hours* to each workspace per calendar month". "Render might restart a Free web service at any time."

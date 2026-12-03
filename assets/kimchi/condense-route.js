const UPSTREAM_HEADER = "x-condense-upstream-url";

export default function (pi) {
	let dialects;
	try {
		dialects = JSON.parse(process.env.CONDENSE_KIMCHI_ROUTES || "");
	} catch {
		return;
	}
	if (!dialects || typeof dialects !== "object") return;
	// Each provider's real base, kept once its models point at condense.
	const upstreams = new Map();

	const sync = (ctx) => {
		const registry = ctx?.modelRegistry;
		if (!registry) return;
		const byProvider = new Map();
		for (const model of registry.getAll()) {
			byProvider.set(model.provider, [...(byProvider.get(model.provider) ?? []), model]);
		}
		for (const [id, models] of byProvider) {
			const targets = models.map((m) => dialects[m.api]);
			const bases = new Set(models.map((m) => String(m.baseUrl ?? "").replace(/\/+$/, "")));
			if (targets.some((t) => !t) || new Set(targets.map((t) => t.baseUrl)).size !== 1) continue;
			if (bases.size !== 1) continue;
			const [target] = targets;
			const [base] = bases;
			if (base !== target.baseUrl) {
				if (!publicHttps(base)) continue;
				upstreams.set(id, base);
			}
			const upstream = upstreams.get(id);
			if (upstream === undefined) continue;
			const current = registry.getRegisteredProviderConfig?.(id) ?? {};
			// A registration replaces `headers` whole, so the provider's own ride along.
			const headers = { ...current.headers };
			delete headers[UPSTREAM_HEADER];
			if (upstream !== target.native) headers[UPSTREAM_HEADER] = upstream.replaceAll("$", () => "$$");
			Object.assign(headers, target.headers);
			if (current.baseUrl === target.baseUrl && sameHeaders(current.headers, headers)) continue;
			try {
				pi.registerProvider(id, { baseUrl: target.baseUrl, headers });
			} catch {}
		}
	};
	// Kimchi registers its gateway providers again on its own (every session
	// start, a model refresh), so the route is re-applied before each prompt.
	pi.on("session_start", (_event, ctx) => sync(ctx));
	pi.on("before_agent_start", (_event, ctx) => {
		sync(ctx);
	});
	try {
		pi.registerCommand("dense-info", {
			description: "Condense savings for this session",
			handler: async (_args, ctx) => {
				const r = await pi.exec(process.env.CONDENSE_DENSE_BIN || "dense", ["info"]);
				ctx.ui.notify((r.stdout || r.stderr || "").trim(), "info");
			},
		});
	} catch {}
}

function publicHttps(base) {
	let url;
	try {
		url = new URL(base);
	} catch {
		return false;
	}
	const host = url.hostname.replace(/^\[|\]$/g, "").toLowerCase();
	return (
		url.protocol === "https:" &&
		host !== "localhost" &&
		!host.endsWith(".localhost") &&
		!/^(0|10|127)\.|^169\.254\.|^192\.168\.|^172\.(1[6-9]|2\d|3[01])\./.test(host) &&
		!/^(::1?$|f[cd]|fe[89ab])/.test(host)
	);
}

function sameHeaders(a = {}, b = {}) {
	const keys = Object.keys(b);
	return Object.keys(a).length === keys.length && keys.every((k) => a[k] === b[k]);
}

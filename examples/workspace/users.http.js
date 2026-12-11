// Sidecar scripts for examples/workspace/users.http
// @timeout 1500

beforeEach((req, ctx) => {
  req.setHeader("X-Request-Id", crypto.uuid());
  ctx.run.startedAt = now();
});

afterEach((res, req, ctx) => {
  log(`${req.method} ${req.url} -> ${res.status} ${res.reason}`);
});

onError((err, req, ctx) => {
  console.error(`${req.method} ${req.url} failed: ${err}`);
});

request("get_user", {
  after(res) {
    test("returns user record", () => {
      expect(res.status).toBe(200);
      const body = res.json();
      expect(body).toHaveKey("id");
      expect(body.id).toBeTruthy();
    });
    const user = res.json();
    if (user && user.id !== undefined) {
      vars.set("last_user_id", user.id);
    }
  },
});

request("create_user", {
  before(req) {
    const lastId = vars.get("last_user_id");
    if (lastId) {
      req.setHeader("X-Previous-User-Id", lastId);
    }
  },
  after(res) {
    test("creates user", () => {
      expect(res.status).toBeOneOf([200, 201]);
      expect(res.elapsedMs).toBeLessThan(5000);
    });
  },
});

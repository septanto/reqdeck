// Sidecar scripts for examples/workspace/users.http
// @timeout 1500

posterman.script({
  before(req, ctx) {
    req.setHeader("X-Request-Id", crypto.uuid());
    ctx.run.startedAt = now();
  },

  after(req, res, ctx) {
    const outcome = res ? `${res.status} ${res.reason}` : ctx.error;
    log(`${req.method} ${req.url} -> ${outcome}`);
  },

  requests: {
    get_user: {
      after(req, res) {
        if (!res) return;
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
    },

    create_user: {
      before(req) {
        const lastId = vars.get("last_user_id");
        if (lastId) {
          req.setHeader("X-Previous-User-Id", lastId);
        }
      },
      after(req, res) {
        if (!res) return;
        test("creates user", () => {
          expect(res.status).toBeOneOf([200, 201]);
          expect(res.elapsedMs).toBeLessThan(5000);
        });
      },
    },
  },
});

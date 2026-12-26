import Base

# Formal model of ReqDeck GUI state-machine invariants (crates/reqdeck-egui/):
#   1. PanelResponseCache: signature verification & bounded FIFO eviction
#      (crates/reqdeck-egui/src/app/response_cache.rs)
#   2. RequestSession: stale-worker ABA generation guard, stash safety,
#      pending restore, and path-delete cleanup
#      (crates/reqdeck-egui/src/app/request_session.rs, app/mod.rs)
#   3. Script Trust Gate: untrusted workspace scripts can never launch directly
#      (crates/reqdeck-egui/src/app/mod.rs, app/modals.rs)
#   4. FileCardState: BlockId count, pruning (no dangling IDs), active_block
#      validity, and prepend preservation (crates/reqdeck-egui/src/cards/state.rs)
#   5. EditorCaches & diagnostics debounce: cache-key soundness and immediate
#      evaluation for new/clean files (crates/reqdeck-egui/src/app/editor_caches.rs)

# --- 1. PanelResponseCache (response_cache.rs) ------------------------------

type CacheEntry is Data:
  CEntry{key: Nat, path: Nat, sig: Nat, bytes: Nat}

# Entries stored newest-first (head = most recent, tail = oldest).
type PanelCache is Data:
  PCache{entries: List<&2, CacheEntry>, max_entries: Nat, max_bytes: Nat}

def entry_count(xs: List<&2, CacheEntry>) -> Nat:
  match xs:
    case Nil{}:
      0n
    case _ <> t:
      1n+entry_count(t)

def total_cache_bytes(xs: List<&2, CacheEntry>) -> Nat:
  match xs:
    case Nil{}:
      0n
    case CEntry{_, _, _, b} <> t:
      Nat.add(b, total_cache_bytes(t))

def cache_within_bounds(c: PanelCache) -> Bool:
  match c:
    case PCache{+entries, max_entries, max_bytes}:
      Bool.and(
        Nat.is_le(entry_count(entries), max_entries),
        Nat.is_le(total_cache_bytes(entries), max_bytes)
      )

def keep_entry_if(keep: Bool, e: CacheEntry, rest: List<&2, CacheEntry>) -> List<&2, CacheEntry>:
  match keep:
    case True{}:
      e <> rest
    case False{}:
      rest

def detach_key(entries: List<&2, CacheEntry>, +target_key: Nat) -> List<&2, CacheEntry>:
  match entries:
    case Nil{}:
      Nil{}
    case CEntry{+k, p, s, b} <> rest:
      keep_entry_if(
        Bool.not(Nat.is_eq(k, target_key)),
        CEntry{k, p, s, b},
        detach_key(rest, target_key)
      )

def remove_path_entries(entries: List<&2, CacheEntry>, +del_path: Nat) -> List<&2, CacheEntry>:
  match entries:
    case Nil{}:
      Nil{}
    case CEntry{k, +p, s, b} <> rest:
      keep_entry_if(
        Bool.not(Nat.is_eq(p, del_path)),
        CEntry{k, p, s, b},
        remove_path_entries(rest, del_path)
      )

def has_path_entry(entries: List<&2, CacheEntry>, +target_path: Nat) -> Bool:
  match entries:
    case Nil{}:
      False{}
    case CEntry{_, p, _, _} <> rest:
      Bool.or(Nat.is_eq(p, target_path), has_path_entry(rest, target_path))

def keep_fitting_prefix(fits: Bool, head: CacheEntry, tail: List<&2, CacheEntry>) -> List<&2, CacheEntry>:
  match fits:
    case True{}:
      head <> tail
    case False{}:
      Nil{}

# Retain newest prefix whose count <= rem_entries and cumulative bytes <= rem_bytes.
def take_fitting(
  rem_entries: Nat,
  +rem_bytes: Nat,
  entries: List<&2, CacheEntry>
) -> List<&2, CacheEntry>:
  match rem_entries entries:
    case 0n _:
      Nil{}
    case _ Nil{}:
      Nil{}
    case 1n+re CEntry{k, p, s, +b} <> rest:
      keep_fitting_prefix(
        Nat.is_le(b, rem_bytes),
        CEntry{k, p, s, b},
        take_fitting(re, Nat.sub(rem_bytes, b), rest)
      )

def cache_insert_step(
  fits_budget: Bool,
  detached: List<&2, CacheEntry>,
  entry: CacheEntry,
  entry_bytes: Nat,
  +max_entries: Nat,
  +max_bytes: Nat
) -> PanelCache:
  match fits_budget:
    case False{}:
      # Oversized entry (> MAX_CACHE_TOTAL_BYTES) is rejected after detaching old key.
      PCache{take_fitting(max_entries, max_bytes, detached), max_entries, max_bytes}
    case True{}:
      match max_entries:
        case 0n:
          PCache{Nil{}, 0n, max_bytes}
        case 1n+cap_rest:
          PCache{
            entry <> take_fitting(cap_rest, Nat.sub(max_bytes, entry_bytes), detached),
            1n+cap_rest,
            max_bytes
          }

# Mirrors `PanelResponseCache::insert`.
def cache_insert(c: PanelCache, entry: CacheEntry) -> PanelCache:
  match c entry:
    case PCache{entries, +max_entries, +max_bytes} CEntry{+k, p, s, +b}:
      cache_insert_step(
        Nat.is_le(b, max_bytes),
        detach_key(entries, k),
        CEntry{k, p, s, b},
        b,
        max_entries,
        max_bytes
      )

def match_sig_take(sig_ok: Bool, e: CacheEntry) -> Maybe<&2, CacheEntry>:
  match sig_ok:
    case True{}:
      Some{e}
    case False{}:
      None{}

def cache_take_step(
  key_eq: Bool,
  e: CacheEntry,
  sig: Nat,
  expected_sig: Nat,
  rest_result: Maybe<&2, CacheEntry>
) -> Maybe<&2, CacheEntry>:
  match key_eq:
    case True{}:
      match_sig_take(Nat.is_eq(sig, expected_sig), e)
    case False{}:
      rest_result

# Mirrors `PanelResponseCache::take`: returns entry ONLY when key AND signature match.
def cache_take_entries(
  entries: List<&2, CacheEntry>,
  +key: Nat,
  +expected_sig: Nat
) -> Maybe<&2, CacheEntry>:
  match entries:
    case Nil{}:
      None{}
    case CEntry{+k, p, +s, b} <> rest:
      cache_take_step(
        Nat.is_eq(k, key),
        CEntry{k, p, s, b},
        s,
        expected_sig,
        cache_take_entries(rest, key, expected_sig)
      )

def cache_take(c: PanelCache, key: Nat, expected_sig: Nat) -> Maybe<&2, CacheEntry>:
  match c:
    case PCache{entries, _, _}:
      cache_take_entries(entries, key, expected_sig)

def cache_clear(c: PanelCache) -> PanelCache:
  match c:
    case PCache{_, max_entries, max_bytes}:
      PCache{Nil{}, max_entries, max_bytes}

def cache_delete_path(c: PanelCache, del_path: Nat) -> PanelCache:
  match c:
    case PCache{entries, max_entries, max_bytes}:
      PCache{remove_path_entries(entries, del_path), max_entries, max_bytes}

# --- 2. RequestSession (request_session.rs & app/mod.rs) --------------------

type PanelContent is Data:
  PanelEmpty{}
  PanelPending{}
  PanelCompleted{sig: Nat, bytes: Nat}

type ReqSession is Data:
  RSession{
    has_worker: Bool,
    worker_gen: Nat,
    worker_id: Nat,
    worker_path: Nat,
    has_send_all: Bool,
    send_all_path: Nat,
    panel_gen: Nat,
    panel_id: Maybe<&2, Nat>,
    panel_path: Maybe<&2, Nat>,
    panel_content: PanelContent,
    cache: PanelCache,
    has_raw_override: Bool,
    raw_override_path: Nat
  }

def session_panel_gen(s: ReqSession) -> Nat:
  match s:
    case RSession{_, _, _, _, _, _, gen, _, _, _, _, _, _}:
      gen

def session_panel_content(s: ReqSession) -> PanelContent:
  match s:
    case RSession{_, _, _, _, _, _, _, _, _, content, _, _, _}:
      content

def session_cache(s: ReqSession) -> PanelCache:
  match s:
    case RSession{_, _, _, _, _, _, _, _, _, _, cache, _, _}:
      cache

def session_has_worker(s: ReqSession) -> Bool:
  match s:
    case RSession{hw, _, _, _, _, _, _, _, _, _, _, _, _}:
      hw

def session_has_send_all(s: ReqSession) -> Bool:
  match s:
    case RSession{_, _, _, _, hsa, _, _, _, _, _, _, _, _}:
      hsa

def session_has_raw_override(s: ReqSession) -> Bool:
  match s:
    case RSession{_, _, _, _, _, _, _, _, _, _, _, hro, _}:
      hro

def session_panel_id(s: ReqSession) -> Maybe<&2, Nat>:
  match s:
    case RSession{_, _, _, _, _, _, _, pid, _, _, _, _, _}:
      pid

# Mirrors `RequestSession::reset_for_session_change`:
# cancels worker, clears send_all & raw_panel_override & cache & response_identity,
# resets panel to Empty, and increments panel_generation (Rust uses `wrapping_add`;
# Nat here is unbounded, so wraparound at u64::MAX is not modeled).
def reset_for_session_change(s: ReqSession) -> ReqSession:
  match s:
    case RSession{_, _, _, _, _, _, gen, _, _, _, cache, _, _}:
      RSession{
        False{},
        0n,
        0n,
        0n,
        False{},
        0n,
        1n+gen,
        None{},
        None{},
        PanelEmpty{},
        cache_clear(cache),
        False{},
        0n
      }

# Mirrors `RequestSession::stash_displayed_response`:
# ONLY stashes a PanelCompleted state with a known panel_id and panel_path.
# PanelCompleted also models script-report-only states (`response.script_report`
# without an HTTP response), which the Rust stashes too;
# PanelEmpty and PanelPending are NEVER inserted into panel_cache.
def stash_displayed(s: ReqSession) -> ReqSession:
  match s:
    case RSession{hw, wg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}:
      match pid pp content:
        case Some{id} Some{p} PanelCompleted{sig, bytes}:
          RSession{
            hw, wg, wid, wp, hsa, sap, pg,
            None{}, None{}, PanelEmpty{},
            cache_insert(cache, CEntry{id, p, sig, bytes}),
            hro, rop
          }
        case _ _ _:
          RSession{
            hw, wg, wid, wp, hsa, sap, pg,
            None{}, None{}, PanelEmpty{},
            cache,
            hro, rop
          }

# Mirrors `poll_http_worker` generation check (`poll_http_worker` in `app/mod.rs`):
# when `outcome_gen != panel_gen`, discards the outcome (clears worker & send_all,
# leaves panel content, panel_id, cache, and panel_gen untouched).
def poll_worker_step(
  gen_matches: Bool,
  s: ReqSession,
  outcome_sig: Nat,
  outcome_bytes: Nat
) -> ReqSession:
  match gen_matches:
    case False{}:
      match s:
        case RSession{_, _, _, _, _, _, pg, pid, pp, content, cache, hro, rop}:
          RSession{False{}, 0n, 0n, 0n, False{}, 0n, pg, pid, pp, content, cache, hro, rop}
    case True{}:
      match s:
        case RSession{_, _, wid, wp, hsa, sap, pg, _, _, _, cache, hro, rop}:
          RSession{
            False{}, 0n, 0n, 0n, hsa, sap, pg,
            Some{wid}, Some{wp}, PanelCompleted{outcome_sig, outcome_bytes},
            cache, hro, rop
          }

def poll_worker_outcome(
  +s: ReqSession,
  outcome_gen: Nat,
  outcome_sig: Nat,
  outcome_bytes: Nat
) -> ReqSession:
  poll_worker_step(
    Nat.is_eq(outcome_gen, session_panel_gen(s)),
    s,
    outcome_sig,
    outcome_bytes
  )

# Mirrors `RequestSession::sync_panel`:
# if `active_id` matches an in-flight worker at the current `panel_gen`, restores PanelPending.
def sync_panel_with_stashed(
  matches_inflight: Bool,
  stashed: ReqSession,
  active_id: Nat,
  active_path: Nat
) -> ReqSession:
  match matches_inflight stashed:
    case True{} RSession{hw, wg, wid, wp, hsa, sap, pg, _, _, _, cache, hro, rop}:
      RSession{
        hw, wg, wid, wp, hsa, sap, pg,
        Some{active_id}, Some{active_path}, PanelPending{},
        cache, hro, rop
      }
    case False{} RSession{hw, wg, wid, wp, hsa, sap, pg, _, _, _, cache, hro, rop}:
      RSession{
        hw, wg, wid, wp, hsa, sap, pg,
        Some{active_id}, Some{active_path}, PanelEmpty{},
        cache, hro, rop
      }

def matches_active_worker(s: ReqSession, active_id: Nat) -> Bool:
  match s:
    case RSession{hw, wg, wid, _, _, _, pg, _, _, _, _, _, _}:
      Bool.and(hw, Bool.and(Nat.is_eq(wg, pg), Nat.is_eq(wid, active_id)))

def sync_panel(+s: ReqSession, +active_id: Nat, active_path: Nat) -> ReqSession:
  sync_panel_with_stashed(matches_active_worker(s, active_id), stash_displayed(s), active_id, active_path)

# Mirrors `RequestSession::apply_path_mutation` for FileDeleted / DirDeleted:
# cancels matching worker, clears matching send_all/raw_override/panel, and purges cache.
def clear_flag_if_match(flag: Bool, path: Nat, del_path: Nat) -> Bool:
  match flag:
    case False{}:
      False{}
    case True{}:
      Bool.not(Nat.is_eq(path, del_path))

def maybe_path_matches(mp: Maybe<&2, Nat>, del_path: Nat) -> Bool:
  match mp:
    case None{}:
      False{}
    case Some{p}:
      Nat.is_eq(p, del_path)

def apply_session_delete_step(
  panel_deleted: Bool,
  hw: Bool,
  wg: Nat,
  wid: Nat,
  wp: Nat,
  hsa: Bool,
  sap: Nat,
  pg: Nat,
  pid: Maybe<&2, Nat>,
  pp: Maybe<&2, Nat>,
  content: PanelContent,
  cache: PanelCache,
  hro: Bool,
  rop: Nat
) -> ReqSession:
  match panel_deleted:
    case True{}:
      RSession{hw, wg, wid, wp, hsa, sap, pg, None{}, None{}, PanelEmpty{}, cache, hro, rop}
    case False{}:
      RSession{hw, wg, wid, wp, hsa, sap, pg, pid, pp, content, cache, hro, rop}

def apply_session_delete(s: ReqSession, +del_path: Nat) -> ReqSession:
  match s:
    case RSession{hw, wg, wid, +wp, hsa, +sap, pg, pid, +pp, content, cache, hro, +rop}:
      apply_session_delete_step(
        maybe_path_matches(pp, del_path),
        clear_flag_if_match(hw, wp, del_path),
        wg,
        wid,
        wp,
        clear_flag_if_match(hsa, sap, del_path),
        sap,
        pg,
        pid,
        pp,
        content,
        cache_delete_path(cache, del_path),
        clear_flag_if_match(hro, rop, del_path),
        rop
      )

# --- 3. Script Trust Gate (`submit_prepared_request` in app/mod.rs, `handle_trust_scripts_modal` in app/modals.rs) --------

type SubmitOutcome is Data:
  LaunchDirect{with_script: Bool}
  OpenTrustModal{}

type TrustAction is Data:
  TrustApprove{}
  TrustSendWithout{}
  TrustViewScript{}
  TrustCancel{}

type TrustResolution is Data:
  TrustResolved{now_trusted: Bool, launched: Bool, ran_script: Bool}

def submit_request(has_script: Bool, workspace_trusted: Bool) -> SubmitOutcome:
  match has_script workspace_trusted:
    case True{} False{}:
      OpenTrustModal{}
    case True{} True{}:
      LaunchDirect{True{}}
    case False{} _:
      LaunchDirect{False{}}

def resolve_trust_modal(action: TrustAction) -> TrustResolution:
  match action:
    case TrustApprove{}:
      TrustResolved{True{}, True{}, True{}}
    case TrustSendWithout{}:
      TrustResolved{False{}, True{}, False{}}
    case TrustViewScript{}:
      TrustResolved{False{}, False{}, False{}}
    case TrustCancel{}:
      TrustResolved{False{}, False{}, False{}}

# Safety predicate: no trust resolution can ever run a script while untrusted.
def trust_resolution_safe(r: TrustResolution) -> Bool:
  match r:
    case TrustResolved{trusted, _, ran_script}:
      match trusted ran_script:
        case False{} True{}:
          False{}
        case _ _:
          True{}

# --- 4. FileCardState BlockId Consistency (cards/state.rs) ------------------

def nat_len(xs: List<&2, Nat>) -> Nat:
  match xs:
    case Nil{}:
      0n
    case _ <> t:
      1n+nat_len(t)

def id_in_list(+id: Nat, xs: List<&2, Nat>) -> Bool:
  match xs:
    case Nil{}:
      False{}
    case h <> t:
      Bool.or(Nat.is_eq(id, h), id_in_list(id, t))

def subset_of(sub: List<&2, Nat>, +sup: List<&2, Nat>) -> Bool:
  match sub:
    case Nil{}:
      True{}
    case h <> t:
      Bool.and(id_in_list(h, sup), subset_of(t, sup))

def keep_nat_if(keep: Bool, x: Nat, rest: List<&2, Nat>) -> List<&2, Nat>:
  match keep:
    case True{}:
      x <> rest
    case False{}:
      rest

def filter_in_list(xs: List<&2, Nat>, +allowed: List<&2, Nat>) -> List<&2, Nat>:
  match xs:
    case Nil{}:
      Nil{}
    case +h <> t:
      keep_nat_if(id_in_list(h, allowed), h, filter_in_list(t, allowed))

def gen_fresh_ids(count: Nat, +next_id: Nat) -> List<&2, Nat>:
  match count:
    case 0n:
      Nil{}
    case 1n+p:
      next_id <> gen_fresh_ids(p, 1n+next_id)

def append_nats(a: List<&2, Nat>, b: List<&2, Nat>) -> List<&2, Nat>:
  match a:
    case Nil{}:
      b
    case h <> t:
      h <> append_nats(t, b)

def resize_block_ids(target: Nat, ids: List<&2, Nat>, +next_id: Nat) -> List<&2, Nat>:
  match target ids:
    case 0n _:
      Nil{}
    case 1n+p Nil{}:
      next_id <> resize_block_ids(p, Nil{}, 1n+next_id)
    case 1n+p h <> t:
      h <> resize_block_ids(p, t, next_id)

def first_id(xs: List<&2, Nat>) -> Maybe<&2, Nat>:
  match xs:
    case Nil{}:
      None{}
    case h <> _:
      Some{h}

def keep_or_fallback(valid: Bool, id: Nat, fallback: Maybe<&2, Nat>) -> Maybe<&2, Nat>:
  match valid:
    case True{}:
      Some{id}
    case False{}:
      fallback

def repair_active(active: Maybe<&2, Nat>, +ids: List<&2, Nat>) -> Maybe<&2, Nat>:
  match active:
    case None{}:
      first_id(ids)
    case Some{+id}:
      keep_or_fallback(id_in_list(id, ids), id, first_id(ids))

type CardState is Data:
  Cards{
    block_ids: List<&2, Nat>,
    expanded: List<&2, Nat>,
    body_shown: List<&2, Nat>,
    drafts: List<&2, Nat>,
    active: Maybe<&2, Nat>,
    next_id: Nat
  }

def sync_block_count_with(
  +new_ids: List<&2, Nat>,
  expanded: List<&2, Nat>,
  body_shown: List<&2, Nat>,
  drafts: List<&2, Nat>,
  active: Maybe<&2, Nat>,
  next_id: Nat
) -> CardState:
  Cards{
    new_ids,
    filter_in_list(expanded, new_ids),
    filter_in_list(body_shown, new_ids),
    filter_in_list(drafts, new_ids),
    repair_active(active, new_ids),
    next_id
  }

# Mirrors `FileCardState::sync_block_count`:
# resizes `block_ids` to `target`, prunes dangling IDs from all per-card sets,
# and keeps `active` valid (None iff target == 0, Some{in block_ids} iff target > 0).
def sync_block_count(st: CardState, +target: Nat) -> CardState:
  match st:
    case Cards{ids, exp, body, drafts, active, +next_id}:
      sync_block_count_with(
        resize_block_ids(target, ids, next_id),
        exp,
        body,
        drafts,
        active,
        Nat.add(next_id, target)
      )

# Mirrors `FileCardState::on_blocks_prepended`:
# prepends `delta` new IDs before existing blocks, preserving all existing BlockIds.
def on_blocks_prepended(st: CardState, +delta: Nat) -> CardState:
  match st:
    case Cards{ids, exp, body, drafts, active, +next_id}:
      Cards{
        append_nats(gen_fresh_ids(delta, next_id), ids),
        exp,
        body,
        drafts,
        active,
        Nat.add(next_id, delta)
      }

def card_block_ids(st: CardState) -> List<&2, Nat>:
  match st:
    case Cards{ids, _, _, _, _, _}:
      ids

def card_sets_valid(st: CardState) -> Bool:
  match st:
    case Cards{+ids, exp, body, drafts, _, _}:
      Bool.and(
        subset_of(exp, ids),
        Bool.and(subset_of(body, ids), subset_of(drafts, ids))
      )

def card_active_valid(st: CardState) -> Bool:
  match st:
    case Cards{ids, _, _, _, active, _}:
      match ids active:
        case Nil{} None{}:
          True{}
        case h <> t Some{a}:
          id_in_list(a, h <> t)
        case _ _:
          False{}

# --- 5. EditorCaches & Diagnostics Debounce (editor_caches.rs) --------------

type VarsCacheKey is Data:
  VKey{path: Nat, buf_rev: Nat, env_rev: Nat}

def vars_cache_hit(cached: VarsCacheKey, requested: VarsCacheKey) -> Bool:
  match cached requested:
    case VKey{p1, b1, e1} VKey{p2, b2, e2}:
      Bool.and(Nat.is_eq(p1, p2), Bool.and(Nat.is_eq(b1, b2), Nat.is_eq(e1, e2)))

type DiagDecision is Data:
  DiagUseCached{}
  DiagRunNow{}
  DiagWaitDebounce{}

# Mirrors `EditorCaches::script_diagnostics` / `http_diagnostics`:
# 1. Exact cache hit -> use cached diagnostics.
# 2. Cache miss on new file OR clean (!dirty) buffer -> run immediately.
# 3. Cache miss while dirty -> run iff debounce interval elapsed, else wait.
def decide_diagnostics(
  cache_hit: Bool,
  is_new_file: Bool,
  is_dirty: Bool,
  elapsed_ready: Bool
) -> DiagDecision:
  match cache_hit:
    case True{}:
      DiagUseCached{}
    case False{}:
      match is_new_file:
        case True{}:
          DiagRunNow{}
        case False{}:
          match is_dirty:
            case False{}:
              DiagRunNow{}
            case True{}:
              match elapsed_ready:
                case True{}:
                  DiagRunNow{}
                case False{}:
                  DiagWaitDebounce{}

# --- 6. Parallel GUI Trust-Gate Batch Tree ----------------------------------

type TrustTree is Data:
  TrustLeaf{action: TrustAction}
  TrustNode{left: TrustTree, right: TrustTree}

def all_trust_resolutions_safe(tree: TrustTree) -> Bool:
  match tree:
    case TrustLeaf{action}:
      trust_resolution_safe(resolve_trust_modal(action))
    case TrustNode{left, right}:
      l r = all_trust_resolutions_safe(left) all_trust_resolutions_safe(right)
      Bool.and(l, r)

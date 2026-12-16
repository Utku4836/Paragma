"""Reproducible benchmark memory for the performance measurements.

Writes, with a fixed seed (the same bytes on every run), two projects in a
Paragma home and a code folder for each:

  big    5,000 notes in 60 category folders (Turkish and English), 1,000
         errors, 150 decisions, 60 rules, 300 steps, 40 handoffs; its code
         folder is bench/fixture/shopkit plus 400 generated Go files
  small  50 notes, a few records; its code folder is shopkit alone

The files are written straight in Paragma's on-disk format (fast); then pg
is run to link the code and to build the indexes once.

    python -I bench/perf/gen.py <out-dir> --pg <pg binary>

<out-dir> gets: home/ (use it as PARAGMA_HOME), code-big/, code-small/ (git
repositories), manifest.json (what quality.py and run.py check against:
note ids, labelled queries with the exact expected id, notes labelled
current or outdated) and DIGEST (a hash of every generated memory file; it
is the same on every run). The notes use no real data.
"""
import argparse
import hashlib
import json
import os
import random
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from isolation import child_env
ROOT = os.path.dirname(os.path.dirname(HERE))
FIXTURE = os.path.join(ROOT, "bench", "fixture", "shopkit")
SEED = 20260816

# (folder, English term, Turkish term): the 60 category folders
CATEGORIES = [
    ("payments", "payment", "ödeme"), ("refunds", "refund", "iade"), ("cart", "cart", "sepet"),
    ("catalog", "catalog", "katalog"), ("pricing", "pricing", "fiyatlandırma"), ("tax", "tax", "vergi"),
    ("audit", "audit log", "denetim kaydı"), ("auth", "login", "giriş"), ("sessions", "session", "oturum"),
    ("cache", "cache", "önbellek"), ("database", "database", "veritabanı"), ("migrations", "schema change", "şema değişikliği"),
    ("orders", "order", "sipariş"), ("shipping", "shipping", "kargo"), ("invoices", "invoice", "fatura"),
    ("stock", "stock", "stok"), ("search", "search", "arama"), ("images", "image", "görsel"),
    ("webhooks", "webhook", "web kancası"), ("admin", "admin panel", "yönetim paneli"), ("export", "export", "dışa aktarım"),
    ("notify", "notification", "bildirim"), ("metrics", "metric", "ölçüm"), ("nightly", "nightly job", "gece işi"),
    ("reports", "report", "rapor"), ("returns", "return", "geri gönderim"), ("coupons", "coupon", "kupon"),
    ("loyalty", "loyalty points", "sadakat puanı"), ("emails", "email", "e-posta"), ("sms", "text message", "kısa mesaj"),
    ("queues", "queue", "kuyruk"), ("workers", "worker", "işçi süreç"), ("scheduler", "scheduler", "zamanlayıcı"),
    ("logging", "log", "günlük"), ("tracing", "trace", "iz"), ("alerts", "alert", "uyarı"),
    ("deploy", "deploy", "dağıtım"), ("ci", "build pipeline", "derleme hattı"), ("docker", "container", "kapsayıcı"),
    ("config", "config", "yapılandırma"), ("secrets", "secret", "gizli anahtar"), ("permissions", "permission", "yetki"),
    ("users", "user", "kullanıcı"), ("profiles", "profile", "profil"), ("addresses", "address", "adres"),
    ("currency", "currency", "para birimi"), ("time", "time zone", "saat dilimi"), ("i18n", "translation", "çeviri"),
    ("uploads", "upload", "yükleme"), ("downloads", "download", "indirme"), ("api", "API", "API"),
    ("graphql", "GraphQL", "GraphQL"), ("frontend", "frontend", "ön yüz"), ("mobile", "mobile app", "mobil uygulama"),
    ("testing", "test", "test"), ("fixtures", "fixture", "örnek veri"), ("security", "security", "güvenlik"),
    ("privacy", "privacy", "gizlilik"), ("backups", "backup", "yedek"), ("monitoring", "monitoring", "izleme"),
]

# (English, Turkish): an adjective and an object make the unique feature of a note
ADJ = [
    ("nightly", "gecelik"), ("manual", "elle"), ("retry", "yeniden denemeli"), ("lazy", "tembel"), ("batched", "toplu"),
    ("signed", "imzalı"), ("hourly", "saatlik"), ("shared", "ortak"), ("legacy", "eski"), ("partial", "kısmi"),
    ("atomic", "bölünmez"), ("cached", "önbellekli"), ("offline", "çevrimdışı"), ("strict", "katı"), ("sticky", "yapışkan"),
    ("hashed", "özetlenmiş"), ("pooled", "havuzlu"), ("sharded", "parçalı"), ("remote", "uzak"), ("local", "yerel"),
    ("secure", "güvenli"), ("fast", "hızlı"), ("slow", "yavaş"), ("idle", "boştaki"), ("pending", "bekleyen"),
    ("failed", "başarısız"), ("stale", "bayat"), ("fresh", "taze"), ("hidden", "gizli"), ("public", "herkese açık"),
    ("private", "özel"), ("dynamic", "dinamik"), ("static", "sabit"), ("weekly", "haftalık"), ("monthly", "aylık"),
    ("encrypted", "şifreli"), ("compressed", "sıkıştırılmış"), ("duplicate", "yinelenen"), ("orphaned", "sahipsiz"), ("pinned", "sabitlenmiş"),
    ("trial", "deneme"), ("bulk", "yığın"), ("custom", "özel tanımlı"), ("default", "varsayılan"), ("fallback", "yedek yol"),
    ("scoped", "kapsamlı"), ("rolling", "kayan"), ("sampled", "örneklenmiş"), ("masked", "maskelenmiş"), ("throttled", "kısıtlı"),
    ("verified", "doğrulanmış"), ("expired", "süresi dolmuş"), ("merged", "birleştirilmiş"), ("split", "bölünmüş"), ("queued", "kuyruğa alınmış"),
    ("priority", "öncelikli"), ("shadow", "gölge"), ("canary", "kanarya"), ("frozen", "dondurulmuş"), ("mirrored", "yansıtılmış"),
    ("incremental", "artımlı"), ("optional", "isteğe bağlı"), ("required", "zorunlu"), ("smoothed", "yumuşatılmış"), ("tagged", "etiketli"),
]
OBJ = [
    ("reconcile", "mutabakat"), ("ledger", "defter"), ("snapshot", "anlık görüntü"), ("checkpoint", "denetim noktası"), ("handshake", "el sıkışma"),
    ("digest", "özet"), ("window", "pencere"), ("quota", "kota"), ("limiter", "sınırlayıcı"), ("budget", "bütçe"),
    ("token", "jeton"), ("cursor", "imleç"), ("lease", "kira"), ("lock", "kilit"), ("mutex", "karşılıklı dışlama"),
    ("manifest", "bildirim dosyası"), ("bundle", "paket"), ("shard", "parça"), ("replica", "kopya"), ("partition", "bölüm"),
    ("rollup", "toplulaştırma"), ("backfill", "geriye dönük doldurma"), ("replay", "yeniden oynatma"), ("tombstone", "silme işareti"), ("index", "dizin"),
    ("resolver", "çözümleyici"), ("adapter", "bağdaştırıcı"), ("gateway", "ağ geçidi"), ("proxy", "vekil"), ("broker", "aracı"),
    ("sandbox", "kum havuzu"), ("template", "şablon"), ("schema", "şema"), ("validator", "doğrulayıcı"), ("normalizer", "düzenleyici"),
    ("formatter", "biçimleyici"), ("parser", "ayrıştırıcı"), ("encoder", "kodlayıcı"), ("decoder", "kod çözücü"), ("scanner", "tarayıcı"),
    ("sweeper", "süpürücü"), ("janitor", "temizlikçi"), ("watchdog", "bekçi"), ("heartbeat", "kalp atışı"), ("probe", "yoklama"),
    ("beacon", "işaret"), ("ticket", "bilet"), ("voucher", "kupon kodu"), ("receipt", "makbuz"), ("statement", "ekstre"),
    ("balance", "bakiye"), ("threshold", "eşik"), ("margin", "pay"), ("rounding", "yuvarlama"), ("ceiling", "tavan"),
    ("floor", "taban"), ("offset", "kayma"), ("jitter", "titreşim"), ("backoff", "geri çekilme"), ("timeout", "zaman aşımı"),
    ("deadline", "son tarih"), ("grace", "ek süre"), ("cooldown", "bekleme"), ("warmup", "ısınma"), ("drain", "boşaltma"),
    ("cutover", "geçiş"), ("rollback", "geri alma"), ("hotfix", "acil düzeltme"), ("feature flag", "özellik bayrağı"), ("allowlist", "izin listesi"),
    ("blocklist", "engel listesi"), ("whitelist", "beyaz liste"), ("fingerprint", "parmak izi"), ("salt", "tuz"), ("pepper", "biber"),
    ("nonce", "tek kullanımlık sayı"), ("checksum", "sağlama toplamı"), ("trailer", "son bilgi"), ("preamble", "başlangıç bilgisi"), ("envelope", "zarf"),
]
UNITS = [("seconds", "saniye"), ("minutes", "dakika"), ("hours", "saat"), ("days", "gün"), ("items", "kayıt"), ("MB", "MB"), ("requests", "istek"), ("attempts", "deneme")]
REASONS_EN = [
    "the old value made retries pile up", "support kept asking about it", "the provider documents this limit",
    "a load test showed the queue growing", "customers saw duplicates otherwise", "the audit asked for it",
    "it keeps the nightly run under an hour", "memory use doubled without it", "two teams read it differently",
]
REASONS_TR = [
    "eski değer yeniden denemeleri biriktiriyordu", "destek ekibi sürekli soruyordu", "sağlayıcı bu sınırı belgeliyor",
    "yük testi kuyruğun büyüdüğünü gösterdi", "aksi halde müşteriler yinelenen kayıt görüyordu", "denetim bunu istedi",
    "gece çalışmasını bir saatin altında tutuyor", "bu olmadan bellek kullanımı iki katına çıkıyordu", "iki ekip bunu farklı okuyordu",
]
# the error message templates: {file}, {line}, {n}, {a} adjective, {o} object, {c} category term
ERROR_FORMS = [
    ("go", "{file}:{line}: {a} {o} mismatch: got {n} want {m}"),
    ("go", "{file}:{line}: {c} {a} {o} failed: context deadline exceeded after {n}s"),
    ("go", "panic: runtime error: index out of range [{n}] with length {m} in {a} {o}"),
    ("go", "{file}:{line}: unexpected status {code} from {a} {o} of {c}"),
    ("rust", "thread '{c}::{o}::tests::{a}' panicked at {file}:{line}:{col}: called `Option::unwrap()` on a `None` value"),
    ("rust", "error[E0{code}]: cannot borrow `{a}_{o}` as mutable because it is also borrowed as immutable at {file}:{line}:{col}"),
    ("py", "KeyError: '{a}_{o}_{n}' in {file}, line {line}, in {c}_handler"),
    ("py", "{file}:{line}: AssertionError: {a} {o} expected {n} but was {m}"),
    ("js", "TypeError: Cannot read properties of undefined (reading '{a}_{o}') at {file}:{line}:{col}"),
    ("js", "{file}:{line}: UnhandledPromiseRejection: {a} {o} request to {c} service timed out after {n} ms"),
    ("sql", "ERROR: duplicate key value violates unique constraint \"{c}_{o}_{a}_key\" (detail: Key ({o}_id)=({n}) already exists)"),
    ("sql", "database is locked ({code}) while writing {a} {o} for {c}"),
]
CAUSE_EN = [
    "The {a} {o} code assumed the {c} record was already loaded.",
    "A race between the {c} worker and the {a} {o} refresh.",
    "The {c} fixture used a clock that moved on during the test.",
    "The {a} {o} compared strings with different line endings.",
    "An old migration of {c} left the {o} column nullable.",
    "The {a} {o} was cached across the {c} deploy.",
]
FIX_EN = [
    "Load the {c} record first and return early when it is missing.",
    "Take the {c} lock before the {a} {o} refresh.",
    "Pin the clock in the test and restore it with t.Cleanup.",
    "Normalise line endings before comparing the {o}.",
    "Backfill the {o} column and add NOT NULL in the next migration.",
    "Include the schema version in the {a} {o} cache key.",
]
# note sentence templates: English and Turkish. Turkish ones use only invariant
# words (için, ile, sonra, çünkü), so no suffix has to follow the vowels.
S_EN = [
    "The {a} {o} for {c} is set to {n} {u} because {r}.",
    "When the {c} service starts, the {a} {o} runs first; see {ident}.",
    "Do not change the {a} {o} of {c} without asking the owner of {c2}.",
    "A {a} {o} was added to {c} after the incident in week {w}.",
    "{ident} reads the {a} {o} and passes it to {c2}.",
    "Known problem: the {a} {o} and the {c2} {o2} disagree after {n} {u}.",
    "To check the {a} {o} of {c}, run the {c} tests and look at {file}.",
    "The {c} team owns the {a} {o}; the {c2} team only reads it.",
    "We measured the {a} {o} at {n} {u}; the target for {c} is {m} {u}.",
    "Rule of thumb for {c}: keep the {a} {o} below {n} {u}.",
    "Open question about the {a} {o}: should {c2} use the same value as {c}?",
    "The {a} {o} is logged with the {c} request id so support can follow it.",
]
S_TR = [
    "{c} için {a} {o} değeri {n} {u} olarak ayarlandı çünkü {r}.",
    "{c} hizmeti başlarken önce {a} {o} çalışır; bkz. {ident}.",
    "{c} için {a} {o} değerini {c2} sahibine sormadan değiştirme.",
    "{w}. haftadaki olaydan sonra {c} için bir {a} {o} eklendi.",
    "{ident} işlevi {a} {o} değerini okur ve {c2} ile paylaşır.",
    "Bilinen sorun: {n} {u} sonra {a} {o} ile {c2} {o2} birbirini tutmuyor.",
    "{c} için {a} {o} değerini denetlemek için {c} testlerini çalıştır ve {file} dosyasına bak.",
    "{a} {o} {c} ekibinindir; {c2} ekibi yalnızca okur.",
    "{a} {o} değerini {n} {u} ölçtük; {c} için hedef {m} {u}.",
    "{c} için pratik kural: {a} {o} değeri {n} {u} altında kalsın.",
    "{a} {o} hakkında açık soru: {c2} de {c} ile aynı değeri kullanmalı mı?",
    "{a} {o} kaydı, destek ekibi izleyebilsin diye {c} istek kimliğiyle yazılır.",
]
STEP_TEXT = [
    "Measure the {a} {o} of {c} and write the numbers down",
    "Move the {c} {o} to the new {a} schema",
    "Document the {a} {o} for the {c} team",
    "{c} için {a} {o} değerini ölç ve not al",
    "{c} {o} kodunu yeni şemaya taşı",
    "Fix the flaky {c} {o} test",
    "Remove the {a} {o} fallback from {c}",
]
SKIP_DIRS = {".git"}


def camel(*words):
    return "".join(w.title().replace(" ", "") for w in words)


class Gen:
    def __init__(self, out, pg, notes=5000, errors=1000, decisions=150):
        self.sizes = (notes, errors, decisions)
        self.out = os.path.abspath(out)
        self.pg = os.path.abspath(pg)
        self.home = os.path.join(self.out, "home")
        self.rng = random.Random(SEED)
        self.written = []  # (relative path, bytes) for the digest
        self.manifest = {}

    # ---- file helpers
    def write(self, proj, rel, text):
        path = os.path.join(self.home, "projects", proj, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        data = text.strip("\n") + "\n"
        with open(path, "w", encoding="utf-8", newline="\n") as f:
            f.write(data)
        self.written.append((f"{proj}/{rel}", data.encode()))

    def date(self, k):
        # a fixed calendar: k-th record of the year 2026, spread over Jan..Dec
        month = 1 + (k * 7) % 12
        day = 1 + (k * 13) % 28
        return f"2026-{month:02d}-{day:02d}"

    def handoff_date(self, back):
        day = 330 - back * 7  # day of 2026, going back a week each handoff
        month, d = divmod(day, 30)
        return f"2026-{1 + month:02d}-{1 + d % 28:02d}"

    # ---- text
    def sentence(self, tr, cat, a, o, own=False):
        r = self.rng
        c = CATEGORIES[cat]
        c2 = CATEGORIES[r.randrange(len(CATEGORIES))]
        a2, o2 = ADJ[r.randrange(len(ADJ))], OBJ[r.randrange(len(OBJ))]
        u = UNITS[r.randrange(len(UNITS))]
        i = 1 if tr else 0
        if not own and r.random() < 0.5:
            a, o = a2, o2
        ident = camel(a[0], o[0]) + str(r.randrange(2, 90))
        form = r.choice(S_TR if tr else S_EN)
        return form.format(
            a=a[i], o=o[i], o2=o2[i], c=c[2 if tr else 1], c2=c2[2 if tr else 1], n=r.randrange(2, 900),
            m=r.randrange(2, 900), u=u[i], w=r.randrange(1, 52), ident=ident,
            r=r.choice(REASONS_TR if tr else REASONS_EN), file=f"{c[0]}/{o[0].replace(' ', '_')}.go",
        )

    def body(self, tr, cat, a, o, target):
        r = self.rng
        # the first sentence always names the feature
        paras, size = [], 0
        while size < target:
            n = r.randint(2, 4)
            para = " ".join(self.sentence(tr, cat, a, o, own=not paras and j == 0) for j in range(n))
            paras.append(para)
            size += len(para) + 2
        text = "\n\n".join(paras)
        return text[: max(200, target)].rsplit(" ", 1)[0] + "."

    # ---- the code folders
    def make_code(self, name, extra_files):
        d = os.path.join(self.out, name)
        shutil.rmtree(d, ignore_errors=True)
        shutil.copytree(FIXTURE, d, ignore=shutil.ignore_patterns(".git"))
        r = random.Random(SEED + 1)
        for k in range(extra_files):
            pkg = CATEGORIES[k % len(CATEGORIES)][0]
            a, o = ADJ[k % len(ADJ)], OBJ[(k * 7) % len(OBJ)]
            fn = camel(a[0], o[0])
            p = os.path.join(d, "internal", pkg)
            os.makedirs(p, exist_ok=True)
            text = (
                f"package {pkg}\n\n// {fn}{k} is the {a[0]} {o[0]} of {pkg}.\n"
                f"func {fn}{k}(n int) int {{\n\treturn n*{r.randrange(2, 99)} + {r.randrange(1, 999)}\n}}\n\n"
                f"// Plain{k} returns the {o[0]} name.\nfunc Plain{k}() string {{\n\treturn \"{o[0]}-{k}\"\n}}\n"
            )
            with open(os.path.join(p, f"f{k}.go"), "w", newline="\n") as f:
                f.write(text)
        env = child_env(self.home, GIT_AUTHOR_NAME="bench", GIT_AUTHOR_EMAIL="bench@example.invalid",
                   GIT_COMMITTER_NAME="bench", GIT_COMMITTER_EMAIL="bench@example.invalid",
                   GIT_AUTHOR_DATE="2026-01-01T00:00:00Z", GIT_COMMITTER_DATE="2026-01-01T00:00:00Z")
        for args in (["init", "-q", "-b", "main"], ["add", "-A"], ["commit", "-q", "-m", "bench code"]):
            subprocess.run(["git"] + args, cwd=d, env=env, check=True)
        sha = subprocess.run(["git", "rev-parse", "HEAD"], cwd=d, env=env, capture_output=True, text=True, check=True).stdout.strip()
        return d, sha[:12]

    # ---- one project's memory
    def project(self, proj, n_notes, n_err, n_dec, n_rules, n_steps, n_handoffs, commit, seed_shift):
        r = self.rng
        # unique (adjective, object) feature pairs
        pairs = [(i, j) for i in range(len(ADJ)) for j in range(len(OBJ))]
        r.shuffle(pairs)
        need = n_notes + n_err + n_dec
        pairs = (pairs * (need // len(pairs) + 1))[:need]
        ids = {"n": 0, "e": 0, "d": 0, "r": 0}

        def next_id(kind):
            ids[kind] += 1
            return f"{kind}{ids[kind]}"

        notes, labels, queries = [], {"current": [], "outdated": []}, []
        cur_symbols = [("cart/cart.go", "Total"), ("cart/cart.go", "Subtotal"), ("pricing/tax.go", "WithTax"),
                       ("catalog/catalog.go", "Load"), ("payments/payments.go", "Charge"), ("audit/audit.go", "Record")]
        paths_by_cat = {}
        for k in range(n_notes):
            ai, oi = pairs[k]
            a, o = ADJ[ai], OBJ[oi]
            cat = k % len(CATEGORIES) if k < len(CATEGORIES) else r.randrange(len(CATEGORIES))
            folder = CATEGORIES[cat][0]
            tr = r.random() < 0.45
            if tr:
                title = f"{a[1]} {o[1]}"
            else:
                title = f"{a[0]} {o[0]}"
            slug = re.sub(r"[^a-z0-9]+", "-", f"{a[0]} {o[0]} {k}".lower()).strip("-")
            nid = next_id("n")
            # lengths 200..2000, more short than long
            target = int(200 + 1800 * (r.random() ** 2))
            text = self.body(tr, cat, a, o, target)
            fm = ["---", f"id: {nid}", "type: note", f"title: {title}"]
            label = None
            if k % 25 == 0:
                # a note about code: current (the code is there) or outdated (gone)
                if (k // 25) % 2 == 0:
                    f, s = cur_symbols[(k // 50) % len(cur_symbols)]
                    label = "current"
                else:
                    f, s = f"{folder}/legacy_{o[0].replace(' ', '_')}.go", camel(a[0], o[0]) + "Legacy"
                    label = "outdated"
                fm += [f"files: [{f}]", f"symbols: [{s}]", f"commit: {commit}"]
                labels[label].append(nid)
            fm.append("---")
            prior = paths_by_cat.get(folder, [])
            if prior and r.random() < 0.15:
                text += f"\n\nSee also [[{folder}/{r.choice(prior)}]]."
            paths_by_cat.setdefault(folder, []).append(slug)
            self.write(proj, f"{folder}/{slug}.md", "\n".join(fm) + "\n" + text)
            notes.append({"id": nid, "path": f"{folder}/{slug}", "tr": tr, "a": a, "o": o, "cat": cat, "label": label})

        # errors
        errors, seen_sigs = [], set()
        for k in range(n_err):
            ai, oi = pairs[n_notes + k]
            a, o = ADJ[ai], OBJ[oi]
            cat = r.randrange(len(CATEGORIES))
            c = CATEGORIES[cat]
            lang, form = ERROR_FORMS[k % len(ERROR_FORMS)]
            ext = {"go": "go", "rust": "rs", "py": "py", "js": "ts", "sql": "sql"}[lang]
            file = f"{c[0]}/{o[0].replace(' ', '_')}.{ext}"
            vals = dict(file=file, line=r.randrange(5, 900), col=r.randrange(1, 60), n=r.randrange(2, 9000),
                        m=r.randrange(2, 9000), code=r.choice([404, 500, 502, 503, 5, 308, 502]),
                        a=a[0], o=o[0], c=c[1])
            line = form.format(**vals)
            sig = re.sub(r"\d+", "<n>", line)
            if sig in seen_sigs:  # the same normalised line: name the worker
                line += f" (worker {k}x)"
                sig = re.sub(r"\d+", "<n>", line)
            eid = next_id("e")
            cause = r.choice(CAUSE_EN).format(a=a[0], o=o[0], c=c[1])
            fix = r.choice(FIX_EN).format(a=a[0], o=o[0], c=c[1])
            seen = 1 + (k % 5 == 0) * r.randrange(1, 9)
            files = f"[{file}]"
            extra = []
            if k % 20 == 0:
                extra = [f"commit: {commit}"]
                if k % 40 == 0:
                    files = f"[{c[0]}/legacy_{o[0].replace(' ', '_')}.go]"
                    labels["outdated"].append(eid)
                else:
                    files = f"[{cur_symbols[(k // 20) % len(cur_symbols)][0]}]"
                    labels["current"].append(eid)
            title = sig if len(sig) < 70 else sig[:67] + "..."
            fm = ["---", f"id: {eid}", "type: error", "title: " + json.dumps(title), "signature: " + json.dumps(sig),
                  f"files: {files}", f"seen: {seen}", f"last_seen: {self.date(k)}", "status: active"] + extra + ["---"]
            body = f"## Symptom\n{line}\n\n## Cause\n{cause}\n\n## Fix\n{fix}"
            slug = re.sub(r"[^a-z0-9]+", "-", sig.lower()).strip("-")[:48].strip("-") + f"-{k}"
            self.write(proj, f"errors/{slug}.md", "\n".join(fm) + "\n" + body)
            assert sig not in seen_sigs, sig
            seen_sigs.add(sig)
            errors.append({"id": eid, "line": line, "sig": sig, "a": a, "o": o, "cat": cat, "lang": lang})

        # decisions
        decisions = []
        for k in range(n_dec):
            ai, oi = pairs[n_notes + n_err + k]
            a, o = ADJ[ai], OBJ[oi]
            cat = r.randrange(len(CATEGORIES))
            c = CATEGORIES[cat]
            did = next_id("d")
            title = f"Use a {a[0]} {o[0]} for {c[1]}"
            superseded = k % 15 == 14
            fm = ["---", f"id: {did}", "type: decision", f"title: {title}",
                  f"status: {'superseded' if superseded else 'active'}", f"date: {self.date(k)}", f"commit: {commit}"]
            if superseded:
                fm.append(f"superseded_by: d{k + 2}")
            fm.append("---")
            body = (f"## Decision\n{title}; the value is {r.randrange(2, 500)} {r.choice(UNITS)[0]}.\n\n"
                    f"## Why\n{r.choice(REASONS_EN).capitalize()}.\n\n## Alternatives\nA {r.choice(ADJ)[0]} {r.choice(OBJ)[0]}: too slow.")
            slug = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")[:40].strip("-") + f"-{k}"
            self.write(proj, f"decisions/{slug}.md", "\n".join(fm) + "\n" + body)
            decisions.append({"id": did, "a": a, "o": o, "cat": cat})

        # rules, in a few groups
        groups = ["Safety", "Tests", "Code", "Release", "General", "Docs"]
        lines = ["---", "type: rule", "title: Rules", "---"]
        by_group = {g: [] for g in groups}
        for k in range(n_rules):
            c = CATEGORIES[k % len(CATEGORIES)]
            a, o = ADJ[(k * 3) % len(ADJ)], OBJ[(k * 5) % len(OBJ)]
            by_group[groups[k % len(groups)]].append(
                f"- {next_id('r')}: Never change the {a[0]} {o[0]} of {c[1]} without a test in {c[0]}/")
        for g in groups:
            if by_group[g]:
                lines += [f"## {g}"] + by_group[g] + [""]
        self.write(proj, "rules.md", "\n".join(lines))

        # project.md: goal, steps, handoffs
        steps = []
        for k in range(n_steps):
            c = CATEGORIES[k % len(CATEGORIES)]
            a, o = ADJ[(k * 7) % len(ADJ)], OBJ[(k * 11) % len(OBJ)]
            text = STEP_TEXT[k % len(STEP_TEXT)].format(a=a[0] if "{a}" in STEP_TEXT[k % len(STEP_TEXT)] else "", o=o[0], c=c[1])
            if k % len(STEP_TEXT) in (3, 4):
                text = STEP_TEXT[k % len(STEP_TEXT)].format(a=a[1], o=o[1], c=c[2])
            steps.append(f"- [{'x' if k < n_steps - 40 else ' '}] {text} ({k})")
        hand = []
        for k in range(n_handoffs):
            c = CATEGORIES[(k * 3) % len(CATEGORIES)]
            a, o = ADJ[(k * 5) % len(ADJ)], OBJ[(k * 9) % len(OBJ)]
            hand.append(
                f"### {self.handoff_date(n_handoffs - k)} 1{k % 10}:{(k * 7) % 60:02d}Z · bench\n"
                f"Worked on the {a[0]} {o[0]} of {c[1]}; next is the {c[1]} tests.\n\n"
                f"Written to memory: n{k + 1}, e{k + 1}, d{k + 1}")
        goal = f"Measure {proj}: a synthetic project for the performance benchmark"
        self.write(proj, "project.md", "---\nid: p1\ntype: project\ntitle: " + proj + "\n---\n## Goal\n" + goal
                   + "\n\n## Steps\n" + "\n".join(steps) + "\n\n## Handoffs\n" + "\n\n".join(hand))
        return notes, errors, decisions, labels

    # ---- labelled queries: the text asked, the one id that must come up
    def queries(self, notes, errors, decisions):
        r = random.Random(SEED + 2)
        q = []

        def add(kind, text, expect):
            q.append({"kind": kind, "query": text, "expect": expect})

        en = r.sample([n for n in notes if not n["tr"]], min(100, sum(1 for n in notes if not n["tr"])))
        tr = r.sample([n for n in notes if n["tr"]], min(80, sum(1 for n in notes if n["tr"])))
        for n in en[:40]:
            add("note-en", f"{n['a'][0]} {n['o'][0]} {CATEGORIES[n['cat']][1]}", n["id"])
        for n in tr[:35]:
            add("note-tr", f"{CATEGORIES[n['cat']][2]} {n['a'][1]} {n['o'][1]}", n["id"])
        # the other language than the note's
        for n in en[40:55]:
            add("cross-lingual", f"{CATEGORIES[n['cat']][2]} {n['a'][1]} {n['o'][1]}", n["id"])
        for n in tr[35:50]:
            add("cross-lingual", f"{CATEGORIES[n['cat']][1]} {n['a'][0]} {n['o'][0]}", n["id"])
        for n in en[55:75]:
            add("question-en", f"what is the {n['a'][0]} {n['o'][0]} for {CATEGORIES[n['cat']][1]}", n["id"])
        for n in tr[50:65]:
            add("question-tr", f"{CATEGORIES[n['cat']][2]} için {n['a'][1]} {n['o'][1]} nedir", n["id"])
        for e in r.sample(errors, min(40, len(errors))):
            line = e["line"]
            # same line with other numbers, as a later run prints it
            line = re.sub(r"\d+", lambda m: str(int(m.group()) + 1), line)
            add("error-line", line, e["id"])
        for d in r.sample(decisions, min(15, len(decisions))):
            c = CATEGORIES[d["cat"]]
            add("decision", f"decision {d['a'][0]} {d['o'][0]} {c[1]}", d["id"])
        return q

    def digest(self):
        h = hashlib.sha256()
        for rel, data in sorted(self.written):
            h.update(rel.encode() + b"\0" + data + b"\0")
        return h.hexdigest()

    def run_pg(self, args, cwd):
        env = child_env(self.home)
        p = subprocess.run([self.pg] + args, cwd=cwd, env=env, capture_output=True, text=True)
        if p.returncode != 0:
            sys.exit(f"pg {' '.join(args)} failed ({p.returncode}): {p.stdout}{p.stderr}")
        return p.stdout

    def make(self):
        shutil.rmtree(self.out, ignore_errors=True)
        os.makedirs(self.home)
        big_code, big_commit = self.make_code("code-big", 400)
        small_code, small_commit = self.make_code("code-small", 0)
        notes, errors, decisions, labels = self.project("big", *self.sizes, 60, 300, 40, big_commit, 0)
        s_notes, s_errors, s_decisions, s_labels = self.project("small", 50, 5, 5, 6, 12, 3, small_commit, 1)
        queries = self.queries(notes, errors, decisions)
        digest = self.digest()
        with open(os.path.join(self.out, "DIGEST"), "w") as f:
            f.write(digest + "\n")
        self.manifest = {
            "seed": SEED, "digest": digest, "code_commit_big": big_commit,
            "counts": {"notes": len(notes), "errors": len(errors), "decisions": len(decisions)},
            "labels": labels, "queries": queries,
            "outdated_notes_big": [n["id"] for n in notes if n["label"] == "outdated"],
            "current_notes_big": [n["id"] for n in notes if n["label"] == "current"],
            "sample_notes": [{"id": n["id"], "path": n["path"]} for n in notes[:30]],
            "sample_errors": [e["id"] for e in errors[:10]],
        }
        with open(os.path.join(self.out, "manifest.json"), "w", encoding="utf-8") as f:
            json.dump(self.manifest, f, indent=1, ensure_ascii=False)
        # link the code and index once (the one place pg runs here)
        self.run_pg(["link", big_code, "-p", "big"], big_code)
        self.run_pg(["link", small_code, "-p", "small"], small_code)
        self.run_pg(["doctor", "-p", "big"], big_code)
        self.run_pg(["doctor", "-p", "small"], small_code)
        return digest


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out")
    ap.add_argument("--pg", required=True, help="the pg binary that links and indexes")
    ap.add_argument("--notes", type=int, default=5000, help="notes in project big (default 5000)")
    ap.add_argument("--errors", type=int, default=1000, help="errors in project big (default 1000)")
    ap.add_argument("--decisions", type=int, default=150, help="decisions in project big (default 150)")
    a = ap.parse_args()
    g = Gen(a.out, a.pg, a.notes, a.errors, a.decisions)
    digest = g.make()
    print(f"memory written to {g.home}\nDIGEST {digest}")


if __name__ == "__main__":
    main()

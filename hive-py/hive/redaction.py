"""The credentials the hive masks, in what a head prints before it reaches the disk (`Pump`) and in the log excerpts of a
break's reason and an alert (`redact`), by one list of patterns. What the hive's tools show is not masked (ADR-0205). A command line, a head's action or a tool's output can carry one (`curl -H
"Authorization: Bearer …"`, `GH_TOKEN=… gh`, `psql postgres://user:pass@…`, a printed key file)."""
import array
import contextlib
import fcntl
import json
import os
import re
import select
import termios
import threading

MASK = '[REDACTED]'
WITHHELD = b'[the hive could not redact this line and dropped it]\n'
PIPE_BYTES = 64 * 1024  # what a pipe holds
MIN_VALUE = 8  # characters of a known value, or of one line of it; a shorter one would mask ordinary words
# An environment variable whose value is a secret; GIT_AUTHOR_NAME is none.
SECRET_NAME = re.compile(r'TOKEN|SECRET|PASSWORD|PASSWD|API_?KEY|PRIVATE|CREDENTIAL|COOKIE|AUTH(?!ORS?(?:_|$))', re.I)

# The name of a secret in JSON, YAML or TOML, with any prefix: webhook_secret, db-password, clientSecret.
NAME = (r'(?<![\w-])[\w-]*(?:password|passwd|passphrase|secret|token|api[_-]?key|access[_-]?key|private[_-]?key|'
        r'secret[_-]?key)')
QUOTE = r'\\*["\']'  # with the backslashes of a JSON text that lies inside another one
# A quoted value up to its closing quote, also over several lines; to the end of the line when none follows.
QUOTED = (r'(?:(?P<q>["\'])(?:(?:\\[\s\S]|(?!(?P=q))[^\\])*(?P=q)|[^\n]*)'
          r'|(?P<e>\\+["\'])(?:(?:(?!(?<!\\)(?P=e))[\s\S])*(?P=e)|[^\n]*))')
# What follows `token:` in the message of a failure, whose class heads.provider_failure reads from the log.
FAILURE = (r'(?:unauthori[sz]ed|authenticat(?:e|ion(?:_error|_failed)?)|invalid|expired|failed|connection|network|fetch|too|rate|usage|quota|limit|out|hit|status|'
           r'http(?:/[\d.]+)?|[45]\d\d|server|internal|dns|econn(?:reset|refused|aborted)|enotfound|etimedout)(?=[.,;:]*(?:[\s"\'\\]|$))')

KEY_BEGIN = re.compile(r'-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----')
KEY_END = re.compile(r'-----END [A-Z0-9 ]*PRIVATE KEY-----')
KEY_RUN = r'[A-Za-z0-9+/=]{40,}'  # a line of a key's body, whatever a listing, a diff or a log puts around it
KEY_LINE = re.compile(rf'.*{KEY_RUN}.*|.*(?:Proc-Type|DEK-Info): .*')
KEY_LAST = re.compile(r'[ +-]?\s*(?:\d+[\t:→|]\s*)?[A-Za-z0-9+/=]+')  # the last one is shorter
# A block without its end, cut off or only named: the runs that follow its head closely.
KEY_CUT = (rf'(?:(?:(?!{KEY_RUN})[\s\S]){{0,160}}{KEY_RUN})*'
           r'(?:(?:\s|\\+[nrt])*[A-Za-z0-9+/=]+(?=[\s"\'\\]*$))?')

SECRET_KEY = re.compile(f'(?i){NAME}')
SECRET_TEXT = [
    # a private key block, whole
    (re.compile(rf'{KEY_BEGIN.pattern}(?:(?:(?!-----BEGIN )[\s\S])*?{KEY_END.pattern}|{KEY_CUT})'), MASK),
    # an Authorization (or Proxy-Authorization) header: its scheme kept, its credential masked
    (re.compile(rf'(?i)(\b(?:proxy-)?authorization(?:{QUOTE})?\s*[:=]\s*(?:{QUOTE})?)(?:(bearer|basic|token|digest)\s+)?'
                rf'(?!{FAILURE})[^\s\'",;]+'),
     lambda m: m.group(1) + (m.group(2) + ' ' if m.group(2) else '') + MASK),
    (re.compile(r'(?i)\b(bearer)\s+[A-Za-z0-9._~+/=-]{8,}'), lambda m: m.group(1) + ' ' + MASK),
    # credentials in a URL: scheme://user:pass@host, scheme://token@host
    (re.compile(r'(?i)\b([a-z][a-z0-9+.-]{0,30}://)[^/\s:@\'"]+:[^/\s@\'"]*@'), r'\1' + MASK + '@'),
    (re.compile(r'(?i)\b((?:https?|git|ssh)://)[A-Za-z0-9_-]{20,}@'), r'\1' + MASK + '@'),
    # NAME=value where the name speaks of a secret: GH_TOKEN=, API_KEY=, AWS_SECRET_ACCESS_KEY=, PGPASSWORD=, DB_PASS=
    (re.compile(r'(?i)\b([A-Z0-9_]*(?:(?:TOKEN|SECRET|PASSWORD|PASSWD|PASSPHRASE|_KEY|APIKEY|CREDENTIALS?|_PAT|_AUTH)'
                rf'[A-Z0-9_]{{0,100}}|_PASS))=(?:{QUOTED}|[^\s\'";&|]+)'), r'\1=' + MASK),
    (re.compile(rf'(?i)(?<![\w-])(key|secret|password|token)=(?:{QUOTED}|[^\s\'";&|]+)'), r'\1=' + MASK),
    # "password": "…" in JSON, also in one printed inside a JSON string, password: … in YAML, password = "…" in TOML;
    # the quotes stay. A value on the next line is quoted or alone there.
    (re.compile(rf'(?i)({NAME}(?:{QUOTE})?\s*)(?:([:=]\s*){QUOTED}|(?P<v>:[^\S\n]*)(?!{FAILURE})[^\s,\'"}}]+'
                rf'|(?P<w>:[^\S\n]*\n\s*)(?!{FAILURE})[^\s,\'"}}]+(?=[^\S\n]*(?:\n|$)))'),
     lambda m: (m.group(1) + (m.group(2) or m.group('v') or m.group('w')) + (m.group('q') or m.group('e') or '') + MASK
                + (m.group('q') or m.group('e') or ''))),
    # --token X, --password=X, --api-key X, -p'X' of mysql
    (re.compile(r'(?i)(--(?:[a-z-]{0,100}-)?(?:token|password|passwd|secret|api-key|access-key|auth)(?:=|\s+))'
                rf'(?:{QUOTED}|[^\s\'"]+)'), r'\1' + MASK),
    # token formats that are secrets on their own, wherever they stand
    (re.compile(r'\b(?:gh[opusr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{20,}|'
                r'sk-(?:ant-|proj-)?[A-Za-z0-9_-]{20,}|xox[abprs]-[A-Za-z0-9-]{10,}|xapp-[A-Za-z0-9-]{10,}|'
                r'(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}|ya29\.[0-9A-Za-z_-]{20,}|'
                r'npm_[A-Za-z0-9]{36}|pypi-[A-Za-z0-9_-]{50,}|hf_[A-Za-z0-9]{30,}|'
                r'eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,})'), MASK),
    # a Telegram bot token: 123456789:AA…
    (re.compile(r'(?<![0-9])\d{8,10}:AA[A-Za-z0-9_-]{30,}'), MASK),
]


def redact(text):
    """`text` with the credentials SECRET_TEXT knows replaced by MASK; None stays None."""
    if not text:
        return text
    for pattern, repl in SECRET_TEXT:
        text = pattern.sub(repl, text)
    return text


def head_secrets(env, env_files):
    """The secret values a head gets in its environment: those of a via card's key files and those whose variable is
    named like a secret, but for the path of an existing file (SSH_AUTH_SOCK, a credentials file)."""
    named = (v for k, v in env.items() if SECRET_NAME.search(k) and not (v.startswith('/') and os.path.exists(v)))
    return {*env_files.values(), *named}


class Redactor:
    """Masks the known `values`, as they are and as a JSON string or one inside another writes them, and what SECRET_TEXT
    knows."""

    def __init__(self, values=()):
        forms = set()
        for value in values:
            for part in (value, *value.splitlines()):
                if len(part) >= MIN_VALUE:
                    escaped = {json.dumps(part, ensure_ascii=a)[1:-1] for a in (True, False)}
                    forms |= {part, *escaped, *(json.dumps(e)[1:-1] for e in escaped)}
        longest_first = sorted(forms, key=len, reverse=True)
        self.known = re.compile('|'.join(map(re.escape, longest_first))) if forms else None
        self.in_key = False  # the last plain line lies in a private key block that has not ended

    def text(self, text):
        return redact(self.known.sub(MASK, text) if self.known else text)

    def event(self, value):
        """A JSON value with every string in it masked, a string under a secret's name whole."""
        if isinstance(value, str):
            return self.text(value)
        if isinstance(value, list):
            return self.items(value)
        if isinstance(value, dict):
            return {self.text(k): MASK if isinstance(v, str) and v and SECRET_KEY.fullmatch(k) else self.event(v)
                    for k, v in value.items()}
        return value

    def items(self, values):
        """The values of a JSON list; the lines of a file (a diff's, say) may hold a private key block between them."""
        shown, in_key = [], False
        for v in values:
            if in_key and isinstance(v, str):
                in_key = KEY_END.search(v) is None
                shown.append(MASK)
                continue
            in_key = isinstance(v, str) and opens_key(v)
            shown.append(self.event(v))
        return shown

    def plain(self, line):
        """A line that is no JSON object; a private key block spans several."""
        if self.in_key:
            text = line.rstrip()
            if not text:
                return line  # an encrypted key has a blank line before its body
            self.in_key = KEY_LINE.fullmatch(text) is not None
            if self.in_key or KEY_LAST.fullmatch(text):
                return MASK + '\n'
        self.in_key = opens_key(line)
        body, newline = (line[:-1], '\n') if line.endswith('\n') else (line, '')
        return self.text(body) + newline

    def line(self, raw):
        """One line of a head's output, as bytes. An event of its JSON stream stays one: its strings are masked as the
        head's tools printed them, and an event without a secret keeps its bytes."""
        text = raw.decode(errors='replace')
        if text.startswith('{'):
            try:
                event = json.loads(text)
                shown = self.event(without_delta(event))
            except (ValueError, RecursionError):
                pass
            else:
                return raw if shown == event else dump(shown)
        shown = self.plain(text)
        return raw if shown == text else shown.encode()


def opens_key(text):
    """`text` ends inside a private key block."""
    begin = list(KEY_BEGIN.finditer(text))
    return bool(begin) and KEY_END.search(text, begin[-1].end()) is None


def without_delta(event):
    """A codex app-server event that streams a piece of a text, with the piece's length in its place: a secret split over
    two of them is in neither, and the item's own event repeats the text whole."""
    method, params = event.get('method'), event.get('params')
    if not isinstance(method, str) or not method.lower().endswith('delta') or not isinstance(params, dict):
        return event
    return {**event, 'params': {k: f'[{len(v)} characters]' if k.startswith('delta') and isinstance(v, str) else v
                                for k, v in params.items()}}


def dump(event):
    """The event as one line of a log, in UTF-8 unless it holds half a surrogate pair, which only an escape can spell."""
    try:
        return (json.dumps(event, ensure_ascii=False) + '\n').encode()
    except UnicodeEncodeError:
        return (json.dumps(event) + '\n').encode()


class Pump(threading.Thread):
    """Copies a head's output, the pipe `stream`, into its log (unbuffered), redacted line by line. `heard` gets each line as
    the head wrote it, then None. It reads until every process that holds the pipe has ended, whatever fails on the way: a
    head whose output nobody reads stops at a full pipe. A line it cannot redact is not written. `results` keeps a Claude
    head's `result` events as it wrote them: its answer is the run's report when it wrote no file, and no log (ADR-0205)."""

    def __init__(self, stream, log, redactor, heard=None):
        super().__init__(daemon=True)
        self.stream, self.log, self.redactor, self.heard = stream, log, redactor, heard or (lambda line: None)
        self.reading = threading.Lock()  # held from taking bytes out of the pipe until `received` counts them
        self.received = self.passed = 0  # the bytes read, and those of them that are done with
        self.ended = False  # the pipe gave its end: nothing holds it any more
        self.results = []
        self.torn = False  # the log ends inside a line that the disk did not take whole

    def run(self):
        begun = []  # the pieces of a line whose end has not come
        try:
            while chunk := self.read():
                *ends, rest = chunk.split(b'\n')
                for end in ends:
                    self.write(b''.join((*begun, end, b'\n')))
                    begun = []
                if rest:
                    begun.append(rest)
                self.passed += len(chunk)
            self.ended = True
            if begun:
                self.write(b''.join(begun))
        finally:
            self.heard(None)

    def read(self):
        select.select([self.stream], [], [])
        with self.reading:
            chunk = os.read(self.stream.fileno(), PIPE_BYTES)
            self.received += len(chunk)
        return chunk

    def write(self, line):
        if line.startswith(b'{') and b'"result"' in line:
            with contextlib.suppress(ValueError, RecursionError):
                event = json.loads(line.decode(errors='replace'))
                if event.get('type') == 'result':
                    self.results.append(event)
        try:
            shown = self.redactor.line(line)
        except Exception:
            shown = WITHHELD
        try:
            left = memoryview(b'\n' + shown if self.torn else shown)
            while left:
                left = left[self.log.write(left):]
                self.torn = True
            self.torn = False
        except OSError:  # a full disk loses the line, as it did when the head wrote the file itself
            pass
        self.heard(line)

    def settle(self):
        """Return once all that an ended head wrote is in its log, however long that takes to redact: what the pipe holds
        now is the last of it. More can only come from a process the head left running, and that is not waited for."""
        with self.reading:
            unread = array.array('i', [0])
            fcntl.ioctl(self.stream.fileno(), termios.FIONREAD, unread)
            end = self.received + unread[0]
        while self.is_alive() and self.passed < end:
            self.join(timeout=.05)
        # Nothing else holds the pipe as a rule: then its end also closes a last line without a newline.
        poll = select.poll()
        poll.register(self.stream, 0)
        if self.ended or any(event & select.POLLHUP for _, event in poll.poll(0)):
            self.join()

# What a terminal of 40 rows and 120 columns shows, for tests that run the real program in one.
import codecs, re, unicodedata


class Screen:
    # What is on the terminal now. The bytes alone do not say it: only cells that changed are
    # written, and the spinner can turn between two pieces of one line.
    TOKEN = re.compile(r'\x1b\[([0-9;?]*)([A-Za-z])|\x1b\][^\x07]*\x07|\x1b[=>]|[^\x1b]')

    def __init__(self):
        self.clear()
        self.row = self.col = 0
        self.decode = codecs.getincrementaldecoder('utf-8')('replace').decode
        self.rest = ''

    def clear(self):
        self.rows = [[' '] * 120 for _ in range(40)]

    def feed(self, data):
        text, at = self.rest + self.decode(data), 0
        while at < len(text):
            token = self.TOKEN.match(text, at)
            if not token:
                break  # The rest of this escape is still to come.
            at = token.end()
            if token[2]:
                self.control(token[2], [int(n) if n.isdigit() else 0 for n in token[1].split(';')])
            elif token[0] == '\r':
                self.col = 0
            elif len(token[0]) == 1 and token[0] >= ' ':
                if self.col < 120:
                    self.rows[self.row][self.col] = token[0]
                self.col += 2 if unicodedata.east_asian_width(token[0]) in 'WF' else 1
        self.rest = text[at:]
        assert len(self.rest) < 500, 'unknown escape %r' % self.rest[:20]

    def control(self, kind, numbers):
        if kind == 'H':
            row, col = (numbers + [1])[:2]
            self.row, self.col = min(max(row, 1), 40) - 1, max(col, 1) - 1
        elif kind == 'J' and numbers[0] == 2:
            self.clear()
        elif kind == 'K' and numbers[0] == 0:
            self.rows[self.row][self.col:] = [' '] * (120 - self.col)

    def text(self):
        return '\n'.join(''.join(row).rstrip() for row in self.rows)

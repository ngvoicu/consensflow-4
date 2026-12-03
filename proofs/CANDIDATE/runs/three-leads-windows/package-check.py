import sys
sys.path.insert(0, '.')
from textkit.slug import slugify
from textkit.roman import to_roman
for text, want in [('Hello, World!', 'hello-world'), ('  Ready? Set... GO!  ', 'ready-set-go'), ('a--b__c', 'a-b-c'), ('2024 Plan v2', '2024-plan-v2'), ('', '')]:
    got = slugify(text)
    assert got == want, f'slugify({text!r}) is {got!r}, not {want!r}'
for n, want in [(1, 'I'), (4, 'IV'), (9, 'IX'), (14, 'XIV'), (40, 'XL'), (90, 'XC'), (400, 'CD'), (1994, 'MCMXCIV'), (3999, 'MMMCMXCIX')]:
    got = to_roman(n)
    assert got == want, f'to_roman({n}) is {got!r}, not {want!r}'
for n in (0, -1, 4000):
    try:
        to_roman(n)
    except ValueError:
        continue
    raise AssertionError(f'to_roman({n}) did not raise ValueError')
print('slugify and to_roman do what was asked')
from textkit.caesar import caesar
import textkit
for text, shift, want in [('Hello, World!', 3, 'Khoor, Zruog!'), ('xyz', 3, 'abc'), ('abc', -1, 'zab'), ('Abc', 29, 'Def'), ('', 5, ''), ('a1 b2', 52, 'a1 b2')]:
    got = caesar(text, shift)
    assert got == want, f'caesar({text!r}, {shift}) is {got!r}, not {want!r}'
assert textkit.__version__ == '4.7.2', f'__version__ is {textkit.__version__!r}, not 4.7.2, the version you gave'
print('caesar does what was asked, and __version__ is the one you gave')

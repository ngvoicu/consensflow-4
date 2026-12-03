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

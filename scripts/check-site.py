#!/usr/bin/env python3
"""Check static site landmarks, local links and fragment targets without a browser."""
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

root = Path(__file__).resolve().parent.parent / 'site'
# Only user-initiated links may leave the site. Limit the companion app to the
# two matching preview release pages, never a script, image or other resource.
companion_releases = {
    'https://github.com/Spillers-Technology/tuldMi/releases/tag/shared-library-preview-0.9.0-20261228',
    'https://github.com/Spillers-Technology/tuldMi/releases/tag/intel-preview-0.9.0-20261228',
}


base = "https://spilloid.github.io/rsRewind/"


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__(convert_charrefs=True)
        self.path = path
        self.ids = set()
        self.refs = []
        self.canonical = []
        self.headings = 0
        self.mains = 0
        self.feed(path.read_text(encoding='utf-8'))

    def handle_starttag(self, tag, attrs):
        keys = [key for key, _ in attrs]
        if len(set(keys)) != len(keys):
            raise ValueError(f'{self.path}: duplicate attribute on {tag}')
        attrs = dict(attrs)
        if 'id' in attrs:
            assert attrs['id'] not in self.ids, f'{self.path}: duplicate id'
            self.ids.add(attrs['id'])
        self.headings += tag == 'h1'
        self.mains += tag == 'main'
        if tag == "link" and attrs.get("rel") == "canonical":
            self.canonical.append(attrs.get("href"))
        if tag == "meta" and attrs.get("property") == "og:image":
            image = attrs["content"]
            assert image.startswith(base + "img/"), image
            self.refs.append(image[len(base):])
        for name in ('href', 'src', 'srcset'):
            if name not in attrs:
                continue
            value = attrs[name]
            if tag == "link" and name == "href" and attrs.get("rel") == "canonical":
                continue  # Exact URL checked separately. Never allow remote src/srcset.
            if name == 'srcset':
                self.refs.extend(item.strip().split()[0] for item in value.split(','))
            elif tag == 'a' and name == 'href' and (
                value.startswith('https://github.com/spilloid/rsRewind/')
                or value in companion_releases
            ):
                continue
            elif tag == 'link' and attrs.get('rel') == 'icon' and value.startswith('data:image/'):
                continue
            else:
                self.refs.append(value)


pages = {path.resolve(): Page(path) for path in root.glob('*.html')}
for path, page in pages.items():
    assert page.headings == 1 and page.mains == 1, f'{path}: needs one h1 and main'
    target_url = base if path.name == "index.html" else base + path.name
    assert page.canonical == [target_url], f"{path}: expected canonical {target_url}"
    for ref in page.refs:
        url = urlsplit(ref)
        if url.scheme or url.netloc:
            raise ValueError(f'{path}: unexpected external reference: {ref}')
        target = (path.parent / unquote(url.path)).resolve() if url.path else path
        assert target.is_relative_to(root.resolve()), f'{path}: outside site: {ref}'
        assert target.is_file(), f'{path}: missing {ref}'
        if url.fragment and target in pages:
            assert unquote(url.fragment) in pages[target].ids, f'{path}: missing anchor {ref}'
print(f'site check ok: {len(pages)} pages, local links and landmarks')

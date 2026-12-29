"""Writes the AltStore source from the built IPA: python tools/altstore.py Lucarne.ipa v0.1.0 apps.json"""
import datetime
import json
import os
import plistlib
import re
import sys
import zipfile

REPO = 'LeVraiLunatix/lucarne'
ICON = f'https://raw.githubusercontent.com/{REPO}/main/ios/Sources/Assets.xcassets/AppIcon.appiconset/icon.png'


def source(ipa, tag):
    with zipfile.ZipFile(ipa) as archive:
        name = next(n for n in archive.namelist() if re.fullmatch(r'Payload/[^/]+\.app/Info\.plist', n))
        info = plistlib.loads(archive.read(name))
    version = info['CFBundleShortVersionString']
    assert tag == f'v{version}', f'the IPA says {version}, the tag says {tag}'
    description = ('Ton iPhone devient la webcam de ton PC Windows, en Wi-Fi ou en USB. '
                   'Objectifs, zoom, mise au point, exposition et torche, réglables depuis le PC. '
                   'Gratuit, sans publicité ni filigrane.\n\n'
                   'Il faut aussi l’appli Windows : github.com/' + REPO)
    # shortcut: lists only the latest version; keep older ones here if rollback is ever needed.
    release = {
        'version': version,
        'buildVersion': info['CFBundleVersion'],
        'date': datetime.date.today().isoformat(),
        'localizedDescription': 'Première version.' if version == '0.1.0' else f'Version {version}.',
        'downloadURL': f'https://github.com/{REPO}/releases/download/{tag}/Lucarne.ipa',
        'size': os.path.getsize(ipa),
        'minOSVersion': info['MinimumOSVersion'],
    }
    return {
        'name': 'Lucarne',
        'identifier': 'com.lvnatixx.lucarne.source',
        'website': f'https://github.com/{REPO}',
        'subtitle': 'L’iPhone en webcam pour Windows',
        'iconURL': ICON,
        'tintColor': '#FFD23F',
        'apps': [{
            'name': info['CFBundleDisplayName'],
            'bundleIdentifier': info['CFBundleIdentifier'],
            'developerName': 'LeVraiLunatix',
            'subtitle': 'Webcam pour ton PC',
            'localizedDescription': description,
            'iconURL': ICON,
            'tintColor': '#FFD23F',
            'category': 'utilities',
            'versions': [release],
            'appPermissions': {
                'entitlements': [],
                'privacy': {k: v for k, v in info.items() if k.endswith('UsageDescription')},
            },
        }],
        'news': [],
    }


if __name__ == '__main__':
    ipa, tag, out = sys.argv[1:]
    with open(out, 'w', encoding='utf-8') as file:
        json.dump(source(ipa, tag), file, ensure_ascii=False, indent=2)

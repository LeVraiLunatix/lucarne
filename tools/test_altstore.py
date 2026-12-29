"""python tools/test_altstore.py"""
import os
import plistlib
import tempfile
import zipfile

from altstore import source

with tempfile.TemporaryDirectory() as folder:
    ipa = os.path.join(folder, 'Lucarne.ipa')
    info = {'CFBundleShortVersionString': '1.2.3', 'CFBundleVersion': '7', 'MinimumOSVersion': '26.0',
            'CFBundleDisplayName': 'Lucarne', 'CFBundleIdentifier': 'com.lvnatixx.Lucarne',
            'NSCameraUsageDescription': 'caméra'}
    with zipfile.ZipFile(ipa, 'w') as archive:
        archive.writestr('Payload/Lucarne.app/Info.plist', plistlib.dumps(info, fmt=plistlib.FMT_BINARY))
    app = source(ipa, 'v1.2.3')['apps'][0]
    assert app['versions'][0]['size'] == os.path.getsize(ipa)
    assert app['versions'][0]['downloadURL'].endswith('/v1.2.3/Lucarne.ipa')
    assert app['appPermissions']['privacy'] == {'NSCameraUsageDescription': 'caméra'}
    try:
        source(ipa, 'v9.9.9')
        raise SystemExit('a wrong tag was accepted')
    except AssertionError:
        pass
print('ok')

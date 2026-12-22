"""Build the native per-user x64 Windows Installer using CPython 3.11 for Windows."""
import argparse
import ctypes
import shutil
from pathlib import Path
import tempfile
import uuid
import tomllib
import warnings

with warnings.catch_warnings():
    warnings.simplefilter("ignore", DeprecationWarning)
    import msilib as m
    from msilib import schema, sequence

VERSION = tomllib.loads((Path(__file__).resolve().parents[1] / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
UPGRADE = uuid.UUID("bb0c49b4-5203-4940-86b0-1f24cdd8fec5")
ICO = Path(__file__).with_name("VoidReplay.ico").resolve()
NAME = "VoidReplay"
KEY = r"Software\VoidReplay\Installer"


def verify_executable(path):
    """Do not put a stale binary in a package carrying a newer ProductCode."""
    if len(VERSION.split(".")) != 3 or not all(
        n.isascii() and n.isdecimal() and int(n) <= limit
        for n, limit in zip(VERSION.split("."), (255, 255, 65535))
    ):
        raise SystemExit(f"Unsupported Windows Installer version: {VERSION}")
    version = ctypes.create_unicode_buffer(32)
    size = ctypes.c_uint(len(version))
    get_version = ctypes.WinDLL("msi").MsiGetFileVersionW
    count = ctypes.POINTER(ctypes.c_uint)
    get_version.argtypes = [ctypes.c_wchar_p, ctypes.c_wchar_p, count, ctypes.c_wchar_p, count]
    get_version.restype = ctypes.c_uint
    result = get_version(str(path), version, ctypes.byref(size), None, None)
    if result or version.value != VERSION + ".0":
        raise SystemExit(f"Expected {VERSION}.0 in {path.name}, got {version.value!r} (MSI {result})")


def guid(value):
    return "{" + str(uuid.uuid5(UPGRADE, value)).upper() + "}"


def database(path, work):
    # Set the MSI string pool to Windows Cyrillic before inserting any localized data.
    msi = ctypes.WinDLL("msi")
    handle = ctypes.c_uint()
    def check(code):
        if code:
            raise OSError(code, ctypes.FormatError(code))
    check(msi.MsiOpenDatabaseW(str(path), ctypes.c_void_p(3), ctypes.byref(handle)))
    try:
        (work / "language.idt").write_bytes(b"\r\n\r\n1251\t_ForceCodepage\r\n")
        check(msi.MsiDatabaseImportW(handle, str(work), "language.idt"))
        check(msi.MsiDatabaseCommit(handle))
    finally:
        msi.MsiCloseHandle(handle)
    db = m.OpenDatabase(str(path), m.MSIDBOPEN_TRANSACT)
    for table in schema.tables:
        table.create(db)
    m.add_data(db, "_Validation", schema._Validation_records)
    si = db.GetSummaryInformation(20)
    for k, v in [(m.PID_TITLE, "Installation Database"), (m.PID_SUBJECT, NAME),
                 (m.PID_AUTHOR, NAME), (m.PID_REVNUMBER, m.gen_uuid()),
                 (m.PID_TEMPLATE, "x64;1049"), (m.PID_PAGECOUNT, 500),
                 (m.PID_WORDCOUNT, 10), (m.PID_APPNAME, "VoidReplay Setup")]:
        si.SetProperty(k, v)
    si.Persist()
    return db


def wizard(db):
    m.add_data(db, "Binary", [("Logo", m.Binary(str(ICO)))])
    m.add_data(db, "Icon", [("VoidReplay.ico", m.Binary(str(ICO)))])
    m.add_data(db, "TextStyle", [
        ("Normal", "Segoe UI", 9, 0x38342D, 0),
        ("Title", "Segoe UI", 15, 0x62402F, 1),
        ("Accent", "Segoe UI", 9, 0xAE5281, 1)])
    m.add_data(db, "CheckBox", [("DESKTOPLINK", "1")])
    def dialog(key, title, first, cancel, attr=3):
        page = m.Dialog(db, key, 50, 50, 390, 235, attr,
                        "VOID  /  [ProductVersion]", first, first, cancel)
        page.control("Mark", "Icon", 16, 11, 37, 37, 0x600001, None, "Logo", None, None)
        page.text("Header", 63, 12, 309, 22, 3, r"{&Title}" + title)
        page.text("Meta", 64, 36, 308, 14, 3, r"{&Accent}VOID  //  REPLAY     ·     [ProductVersion]     ·     Windows x64")
        page.line("Rule", 0, 60, 390, 1)
        page.line("Foot", 0, 192, 390, 1)
        return page
    page = dialog("Welcome", "Установка VoidReplay", "Go", "Cancel")
    page.text("Intro", 20, 72, 350, 29, 3,
              "Программа будет доступна в меню «Пуск». Существующие клипы и настройки сохранятся.")
    page.text("Folder", 20, 103, 350, 31, 3, "[INSTALLFOLDER]")
    page.checkbox("Link", 20, 137, 350, 17, 3, "DESKTOPLINK",
                  "Создать ярлык на рабочем столе", "Go")
    page.text("Keys", 20, 165, 350, 20, 3, r"{&Accent}Ctrl + Alt + V    Оверлей        PgDn    Клип        F9    Запись")
    page.pushbutton("Go", 182, 203, 96, 21, 3, "Установить", "Cancel").event("EndDialog", "Return")
    page.pushbutton("Cancel", 285, 203, 86, 21, 3, "Отмена", "Link").event("EndDialog", "Exit")
    page = dialog("Maintenance", "Управление VoidReplay", "Repair", "Cancel")
    page.text("Body", 20, 78, 350, 74, 3,
              "Эта версия уже установлена. Вы можете восстановить файлы программы или удалить её. "
              "Клипы и персональные настройки сохранятся.\r\n\r\nПеред продолжением завершите запись и выйдите из VOID через трей.")
    repair = page.pushbutton("Repair", 70, 203, 110, 21, 3, "Восстановить", "Delete")
    repair.event("[REINSTALLMODE]", "amus", "1", 1)
    repair.event("[REINSTALL]", "ALL", "1", 2)
    repair.event("EndDialog", "Return", "1", 3)
    delete = page.pushbutton("Delete", 187, 203, 91, 21, 3, "Удалить", "Cancel")
    delete.event("[REMOVE]", "ALL", "1", 1)
    delete.event("EndDialog", "Return", "1", 2)
    page.pushbutton("Cancel", 285, 203, 86, 21, 3, "Отмена", "Repair").event("EndDialog", "Exit")
    page = dialog("Progress", "Подождите немного", "Cancel", "Cancel", 1)
    page.text("Status", 20, 87, 350, 32, 3, "Windows применяет изменения.")
    bar = page.control("Bar", "ProgressBar", 20, 120, 350, 14, 1, None, None, None, None)
    bar.mapping("SetProgress", "Progress")
    page.pushbutton("Cancel", 285, 203, 86, 21, 3, "Отмена", "Cancel").event("EndDialog", "Exit")
    for key, title, body in [
            ("Done", "Всё готово", "Запустите VoidReplay из меню «Пуск». Если уже запущена портативная версия, "
             "сначала сохраните нужные клипы и выйдите из неё через трей.\r\n\r\nВ галерее и оверлее можно смотреть клипы со звуком."),
            ("Removed", "Программа удалена", "Ваши клипы и настройки сохранены."),
            ("Cancelled", "Операция отменена", "Мастер завершил работу."),
            ("Failed", "Операция не завершена", "Закройте VOID через трей и проверьте свободное место на диске. Затем повторите попытку.")]:
        page = dialog(key, title, "OK", "OK")
        page.text("Body", 20, 78, 350, 95, 3, body)
        page.pushbutton("OK", 274, 203, 97, 21, 3, "Закрыть", "OK").event("EndDialog", "Return")
    m.add_data(db, "InstallUISequence", [
        ("FindRelatedProducts", None, 100), ("LaunchConditions", None, 200),
        ("CostInitialize", None, 800), ("FileCost", None, 900),
        ("CostFinalize", None, 1000), ("Welcome", "NOT Installed", 1100),
        ("Maintenance", "Installed AND NOT REMOVE AND NOT REINSTALL", 1110),
        ("Progress", None, 1200), ("ExecuteAction", None, 1300),
        ("Done", 'NOT (REMOVE~="ALL")', -1), ("Removed", 'REMOVE~="ALL"', -1),
        ("Cancelled", None, -2), ("Failed", None, -3)])


def build(payload, target, work):
    assert m.Win64 and not target.exists(), "Use 64-bit Python and a new output file"
    db = database(target, work)
    def add(table, *records):
        m.add_data(db, table, records)
    add("Property", ("ProductName", NAME), ("Manufacturer", NAME),
        ("ProductCode", guid("version-x64-" + VERSION)), ("ProductLanguage", "1049"),
        ("UpgradeCode", "{" + str(UPGRADE).upper() + "}"), ("ProductVersion", VERSION),
        ("DefaultUIFont", "Normal"), ("ARPPRODUCTICON", "VoidReplay.ico"),
        ("INSTALLLEVEL", "1"),
        ("MSIRESTARTMANAGERCONTROL", "Disable"),
        ("SecureCustomProperties", "OLDVERSIONS;NEWERVERSION;INSTALLFOLDER;DESKTOPLINK"))
    up = "{" + str(UPGRADE).upper() + "}"
    add("Upgrade", (up, None, VERSION, None, 0, None, "OLDVERSIONS"),
        (up, VERSION, None, None, 2, None, "NEWERVERSION"))
    add("LaunchCondition", ("Installed OR VersionNT64", "Для VOID нужна Windows x64."),
        ("Installed OR NOT NEWERVERSION", "На компьютере уже есть более новая версия VOID."))
    add("Directory", ("TARGETDIR", None, "SourceDir"),
        ("LocalAppDataFolder", "TARGETDIR", "."),
        ("Programs", "LocalAppDataFolder", "Programs"),
        ("INSTALLFOLDER", "Programs", "VOID|VoidReplay"),
        ("ProgramMenuFolder", "TARGETDIR", "."), ("DesktopFolder", "TARGETDIR", "."),
        ("VSTARTMENU", "ProgramMenuFolder", "."), ("VDESKTOP", "DesktopFolder", "."))
    add("Feature", ("Main", None, NAME, "Запись и просмотр клипов", 1, 1, "INSTALLFOLDER", 0))
    def component(cid, folder, condition=None):
        reg = "r" + cid
        add("Component", (cid, guid("component-" + cid), folder, 260, condition, reg))
        add("Registry", (reg, 1, KEY, cid, VERSION, cid))
        add("FeatureComponents", ("Main", cid))
    component("Menu", "VSTARTMENU")
    component("Desktop", "VDESKTOP", "DESKTOPLINK")
    for cid, directory in [("Menu", "VSTARTMENU"), ("Desktop", "VDESKTOP")]:
        add("Shortcut", (cid, directory, "VOID|VoidReplay", cid, "[#VoidExe]", None,
                         "VOID — запись и просмотр клипов", None, "VoidReplay.ico", 0, 1, "INSTALLFOLDER"))
    folders = {Path("."): "INSTALLFOLDER"}
    entries = []
    items = sorted(payload.rglob("*"))
    for i, folder in enumerate([p for p in items if p.is_dir()], 1):
        rel = folder.relative_to(payload)
        key = "d" + uuid.uuid5(UPGRADE, rel.as_posix()).hex
        folders[rel] = key
        add("Directory", (key, folders[rel.parent], f"D{i:06}|{folder.name}"))
    for rel, key in folders.items():
        cid = "c" + key
        component(cid, key)
        add("RemoveFile", ("Remove" + key, cid, None, key, 2))
    for i, path in enumerate([p for p in items if p.is_file()], 1):
        rel = path.relative_to(payload)
        key = "VoidExe" if rel.as_posix()=="VoidReplay.exe" else "f" + uuid.uuid5(UPGRADE, rel.as_posix()).hex
        # The CAB format uses DOS dates. Several crates ship licenses dated
        # 1970, which Windows Installer cannot apply to the unpacked file.
        source = path
        if not 347155200 <= path.stat().st_mtime < 4323283200:
            source = work / key
            shutil.copyfile(path, source)
        entries.append((str(source), key))
        add("File", (key, "c"+folders[rel.parent], f"F{i:06}|{path.name}",
                     path.stat().st_size, VERSION + ".0" if rel.as_posix() in ("VoidReplay.exe", "VoidUpdate.exe") else None, None, 512, i))
    wizard(db)
    steps = {"InstallValidate","InstallInitialize","CostInitialize","FileCost","CostFinalize",
             "ProcessComponents","RemoveFiles","RemoveShortcuts","InstallFiles","CreateShortcuts",
             "RemoveRegistryValues","WriteRegistryValues","RemoveFolders","PublishFeatures",
             "PublishProduct","RegisterUser","RegisterProduct","UnpublishFeatures","InstallFinalize"}
    # Do not touch the startup link on upgrades or if it points to another copy.
    add("CustomAction", ("RemoveStartup", 18 + 64, "VoidExe", "--uninstall-startup"))
    add("InstallExecuteSequence", ("FindRelatedProducts", None, 100),
        ("RemoveStartup", 'Installed AND REMOVE~="ALL" AND NOT UPGRADINGPRODUCTCODE', 3190),
        ("LaunchConditions", None, 200), ("RemoveExistingProducts", "OLDVERSIONS", 1510),
        *[s for s in sequence.InstallExecuteSequence if s[0] in steps])
    cab = work / "files.cab"
    m.FCICreate(str(cab), entries)
    add("Media", (1, len(entries), None, "#files.cab", None, None))
    m.add_stream(db, "files.cab", str(cab))
    db.Commit()
    print(target.name, len(entries), "files", guid("version-x64-" + VERSION))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("dist", type=Path)
    parser.add_argument("out", type=Path)
    args = parser.parse_args()
    base = args.dist.resolve()
    for file in ("VoidReplay.exe", "VoidUpdate.exe", "ffmpeg.exe", "ffprobe.exe", "THIRD-PARTY.md", "licenses"):
        if not (base / file).exists():
            raise SystemExit("Missing " + file)
    verify_executable(base / "VoidReplay.exe")
    verify_executable(base / "VoidUpdate.exe")
    if args.out.exists() or args.out.resolve().is_relative_to(base):
        raise SystemExit("Choose a new MSI path outside dist")
    with tempfile.TemporaryDirectory() as work:
        build(base, args.out.resolve(), Path(work))


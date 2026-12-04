"""Build a current-user Windows Installer package from the exact qualified portable ZIP."""
import ctypes
from hashlib import sha256
from pathlib import Path
import sys
import tempfile
import uuid
import zipfile

import msilib
from msilib import schema, sequence

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from release_identity import VERSION
FAMILY = uuid.UUID("10e85f80-e023-4eb2-9170-71537d744202")
def guid(text):
    return "{"+str(uuid.uuid5(FAMILY,text)).upper()+"}"

def ident(prefix,rel):
    return prefix+sha256(rel.encode("utf8")).hexdigest()[:28]

def file_version(path):
    """Read PE version resources in the same format used by Windows Installer."""
    if path.suffix.lower() not in {".exe", ".dll"}:
        return None, None
    version = ctypes.create_unicode_buffer(64)
    language = ctypes.create_unicode_buffer(1024)
    vlen, llen = ctypes.c_ulong(len(version)), ctypes.c_ulong(len(language))
    result = ctypes.windll.msi.MsiGetFileVersionW(
        str(path), version, ctypes.byref(vlen), language, ctypes.byref(llen)
    )
    if result == 1006:  # ERROR_FILE_INVALID: no VERSIONINFO resource.
        return None, None
    if result:
        raise OSError(result, f"Cannot read Windows file version for {path.name}")
    return version.value or None, language.value or None

def main(archive, target):
    release=sha256(archive.read_bytes()).hexdigest()
    target.parent.mkdir(parents=True,exist_ok=True)
    product=guid("release/v2/"+VERSION+"/"+release)
    db=msilib.init_database(str(target),schema,"Lummix",product,VERSION,"Lummix")
    info=db.GetSummaryInformation(4)
    info.SetProperty(msilib.PID_PAGECOUNT,500)
    # Compressed data and a limited-privilege install by the logged-on user.
    info.SetProperty(msilib.PID_WORDCOUNT,10)
    info.SetProperty(msilib.PID_APPNAME,"Lummix Windows package builder");info.Persist()
    def add(table,rows):msilib.add_data(db,table,rows)
    add("Property",[("UpgradeCode","{"+str(FAMILY).upper()+"}"),("SecureCustomProperties","LUMMIX_OLD;LUMMIX_NEW"),
                    ("ARPNOMODIFY","1"),("ARPPRODUCTICON","LummixIcon"),
                    ("REINSTALLMODE","emus")])
    add("Upgrade",[("{"+str(FAMILY).upper()+"}",None,VERSION,None,512,None,"LUMMIX_OLD"),
                   ("{"+str(FAMILY).upper()+"}",VERSION,None,None,2,None,"LUMMIX_NEW")])
    add("LaunchCondition",[("Installed OR NOT LUMMIX_NEW","A newer Lummix is installed. Open it from Start."),
                           ("VersionNT64","Lummix requires 64-bit Windows.")])
    add("Directory",[("TARGETDIR",None,"SourceDir"),("LocalAppDataFolder","TARGETDIR","."),
                     ("Programs","LocalAppDataFolder","Programs"),("INSTALLDIR","Programs","Lummix"),
                     ("VERSIONDIR","INSTALLDIR",VERSION),("ProgramMenuFolder","TARGETDIR","."),
                     ("SHORTCUTDIR","ProgramMenuFolder","Lummix"),("DesktopFolder","TARGETDIR","."),
                     ("CacheBase","LocalAppDataFolder","Lummix"),
                     ("InstallerCache","CacheBase","Installer"),("ProductCache","InstallerCache",product)])
    add("Feature",[("Studio",None,"Lummix","Local desktop mixing studio",1,1,"INSTALLDIR",0)])
    with tempfile.TemporaryDirectory() as folder,zipfile.ZipFile(archive) as z:
        z.extractall(folder)
        root=Path(folder)/"Lummix"
        folders={".":"VERSIONDIR"}
        cab=msilib.CAB("studio.cab")
        exe_id=None
        for path in sorted(root.rglob("*")):
            rel=path.relative_to(root).as_posix()
            parent=folders[path.parent.relative_to(root).as_posix()]
            if path.is_dir():
                key=ident("d",rel);folders[rel]=key
                add("Directory",[(key,parent,path.name)])
                continue
            file_id=ident("f",rel);component=ident("c",rel)
            number,_=cab.append(str(path),path.name,file_id)
            add("Component",[(component,guid("files/"+VERSION+"/"+rel),parent,256,None,file_id)])
            add("FeatureComponents",[("Studio",component)])
            version,language=file_version(path)
            add("File",[(file_id,component,path.name,path.stat().st_size,version,language,512,number)])
            if rel=="Lummix.exe":exe_id=file_id
        assert exe_id
        cab.commit(db)
        msilib.add_data(db,"Icon",[("LummixIcon",msilib.Binary(str(root/"_internal/Lummix.ico")))])
    add("Component",[("ShortcutComponent",guid("startmenu"),"SHORTCUTDIR",260,None,"StartMenuKey")])
    add("FeatureComponents",[("Studio","ShortcutComponent")])
    add("Registry",[("StartMenuKey",1,r"Software\Lummix\Installer","StartMenu","[SHORTCUTDIR]","ShortcutComponent")])
    add("RegLocator",[("SavedMenu",1,r"Software\Lummix\Installer","StartMenu",18)])
    add("AppSearch",[("SHORTCUTDIR","SavedMenu")])
    add("Component",[("DesktopShortcut",guid("desktop-shortcut"),"DesktopFolder",260,None,"DesktopKey")])
    add("FeatureComponents",[("Studio","DesktopShortcut")])
    add("Registry",[("DesktopKey",1,r"Software\Lummix\Installer","DesktopShortcut","1","DesktopShortcut")])
    add("Shortcut",[("OpenStudio","SHORTCUTDIR","Lummix","ShortcutComponent","[#"+exe_id+"]",None,
                     "Open the Lummix studio",None,"LummixIcon",0,1,"VERSIONDIR"),
                    ("OpenStudioDesktop","DesktopFolder","Lummix","DesktopShortcut","[#"+exe_id+"]",None,
                     "Open the Lummix studio",None,"LummixIcon",0,1,"VERSIONDIR")])
    add("RemoveFile",[("RemoveMenu","ShortcutComponent",None,"SHORTCUTDIR",2),
                      ("RemoveCachedMSI","ShortcutComponent","Lummix.msi","ProductCache",2),
                      ("RemoveEmptyCache","ShortcutComponent",None,"ProductCache",2)])
    # A retained executable can be runnable even when MSI has no file-copy action for it.
    app='"[VERSIONDIR]Lummix.exe"'
    add("CustomAction",[("LaunchStudio",34 | 64 | 128,"VERSIONDIR",app),
                        ("RefreshStartup",34 | 1024,"VERSIONDIR",app+" refresh-startup"),
                        ("RemoveWristAddon",34 | 64,"VERSIONDIR",app+" remove-addon")])
    actions = {"AppSearch","FindRelatedProducts","LaunchConditions","CostInitialize","FileCost","CostFinalize",
               "InstallValidate","InstallInitialize","ProcessComponents","UnpublishFeatures","RemoveShortcuts",
               "RemoveRegistryValues","RemoveFiles","RemoveFolders","CreateFolders","InstallFiles",
               "CreateShortcuts","WriteRegistryValues","RegisterUser","RegisterProduct","PublishFeatures",
               "PublishProduct","InstallFinalize"}
    # Discover related products before checking the newer-version launch condition.
    def ordered(rows):
        return [(name,cond,250 if name=="LaunchConditions" else n) for name,cond,n in rows]
    add("InstallExecuteSequence", ordered([(name,cond,n) for name,cond,n in sequence.InstallExecuteSequence if name in actions])+
        [("RemoveExistingProducts","LUMMIX_OLD",1501),
         ("RemoveWristAddon",'REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE',3100),
         ("RefreshStartup","NOT Installed AND NOT REMOVE",6550),
         ("LaunchStudio",'NOT Installed AND NOT REMOVE AND UILevel >= 3 AND NOT LUMMIX_NO_LAUNCH',6700)])
    add("InstallUISequence",ordered([(name,cond,n) for name,cond,n in sequence.InstallUISequence if name in
                            {"AppSearch","FindRelatedProducts","LaunchConditions","CostInitialize","FileCost","CostFinalize","ExecuteAction"}]))
    db.Commit()
    del info
    db.Close()
    print(target,product,target.stat().st_size,sha256(target.read_bytes()).hexdigest())
    return product

if __name__=="__main__":main(*(Path(value).resolve() for value in sys.argv[1:]))

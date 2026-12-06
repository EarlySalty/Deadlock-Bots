"""Offline build recipe. Accept only preobtained, pinned Ubuntu Noble packages.
No download, installation, Docker, system edits or TLS feature changes."""
import hashlib, os, pathlib, shutil, subprocess, sys
ROOT=pathlib.Path(__file__).resolve().parents[3]
VERSION="3.0.13-0ubuntu3.16"
PACKAGES={
 "libssl-dev":"2b4734df0475e305ac03abb0a2cc5659651ed37ef02d967a1c4033a154cf714b",
 "libssl3t64":"219f43b1cd836a4da550938db5fda93160d269d39a4edcf1f1ce698a470db797",
}
def main():
 if len(sys.argv)!=3:
  raise SystemExit("usage: openssl_sdk.py /path/to/verified-deb-directory check|build")
 source=pathlib.Path(sys.argv[1]).resolve()
 action=sys.argv[2]
 if action not in ("check","build"):raise SystemExit("check or build only")
 for name,digest in PACKAGES.items():
  f=source/f"{name}_{VERSION}_amd64.deb"
  if not f.is_file() or hashlib.sha256(f.read_bytes()).hexdigest()!=digest:
   raise SystemExit(f"Missing or wrong pinned local input: {f.name}")
 sdk=ROOT/"target"/"ccs-openssl-sdk"/VERSION/action
 sdk.mkdir(parents=True,exist_ok=False)
 for name in PACKAGES:
  subprocess.run(["dpkg-deb","-x",str(source/f"{name}_{VERSION}_amd64.deb"),str(sdk)],check=True)
 include=sdk/"usr/include"
 multi=include/"x86_64-linux-gnu/openssl"
 for header in multi.iterdir():
  dst=include/"openssl"/header.name
  if not dst.exists():shutil.copy2(header,dst)
 lib=sdk/"usr/lib/x86_64-linux-gnu"
 assert (include/"openssl/ssl.h").is_file() and (lib/"libssl.so").is_file() and (lib/"libcrypto.so").is_file()
 env={k:v for k,v in os.environ.items() if k in ("HOME","USER","LANG","LC_ALL","RUSTUP_HOME","CARGO_HOME")}
 env.update(PATH="/home/nathanael/.cargo/bin:/usr/local/bin:/usr/bin:/bin",SQLX_OFFLINE="true",CARGO_NET_OFFLINE="true",OPENSSL_INCLUDE_DIR=str(include),OPENSSL_LIB_DIR=str(lib),OPENSSL_NO_VENDOR="1",LD_LIBRARY_PATH=str(lib))
 cmd=["cargo",action,"--workspace","--offline"]+(["--all-targets"] if action=="check" else [])
 log=ROOT.parent.parent/f"openssl-sdk-{action}.log"
 with log.open("w") as out:
  out.write(f"cwd={ROOT}\nargv={cmd!r}\nSDK={VERSION} pinned inputs={PACKAGES!r}\n");out.flush()
  rc=subprocess.run(cmd,cwd=ROOT,env=env,stdout=out,stderr=subprocess.STDOUT).returncode
  out.write(f"\nEXIT_CODE={rc}\n")
 log.with_suffix(".exit").write_text(str(rc)+"\n")
 return rc
if __name__=="__main__":raise SystemExit(main())

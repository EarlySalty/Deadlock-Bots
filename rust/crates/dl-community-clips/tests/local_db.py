"""Full repository SQLx integration tests against a private disposable PG16.
No Docker, no production DSN, no network listener. Requires local TimescaleDB/pgvector.
"""
import os, pathlib, subprocess, tempfile, getpass, urllib.parse, sys
root=pathlib.Path(__file__).resolve().parents[3]
logs=root/"target"/"community-clips-verification"
logs.mkdir(parents=True,exist_ok=True)
(logs/"db-local.exit").unlink(missing_ok=True)
bindir=pathlib.Path(subprocess.check_output(["pg_config","--bindir"],text=True).strip())
cargo="/home/nathanael/.cargo/bin/cargo"
with tempfile.TemporaryDirectory(prefix="community-clips-full-") as tmp:
    d=pathlib.Path(tmp)
    data=d/"data"
    subprocess.run([str(bindir/"initdb"),"-D",str(data),"--auth=trust","--no-locale","--encoding=UTF8","-U","deadlock"],check=True,stdout=subprocess.DEVNULL)
    ctl=[str(bindir/"pg_ctl"),"-D",str(data)]
    subprocess.run(ctl+["-l",str(d/"postgres.log"),"-o",f"-k {d} -c listen_addresses='' -c shared_preload_libraries=timescaledb -p 5432","-w","start"],check=True,stdout=subprocess.DEVNULL)
    try:
        env=os.environ.copy()
        env["PATH"]=str(pathlib.Path(cargo).parent)+":"+env.get("PATH","")
        env["SQLX_OFFLINE"]="true"
        env["CENTRAL_TEST_DSN"]="postgresql://"+"deadlock"+"@localhost/postgres?host="+urllib.parse.quote(str(d),safe="")
        env.pop("DATABASE_URL",None)
        env.pop("DEADLOCK_CENTRAL_DSN",None)
        with (logs/"db-local.log").open("w") as log:
            r=subprocess.run([cargo,"test","-p","dl-community-clips","--test","db","--offline","--","--ignored"],cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT)
        (logs/"db-local.exit").write_text(str(r.returncode)+"\n")
    finally:
        subprocess.run(ctl+["-m","fast","-w","stop"],check=True,stdout=subprocess.DEVNULL)
raise SystemExit(r.returncode)

"""Disposable private PostgreSQL socket; never inherit a production DSN."""
import os, pathlib, subprocess, tempfile, urllib.parse, sys
root=pathlib.Path(__file__).resolve().parents[3]
logs=root.parent.parent
bindir=pathlib.Path(subprocess.check_output(["pg_config","--bindir"],text=True).strip())
env={k:v for k,v in os.environ.items() if k in ("HOME","USER","LANG","LC_ALL","RUSTUP_HOME","CARGO_HOME")}
env.update(PATH="/home/nathanael/.cargo/bin:/usr/local/bin:/usr/bin:/bin",SQLX_OFFLINE="true",CARGO_NET_OFFLINE="true",CARGO_BUILD_JOBS="4")
with tempfile.TemporaryDirectory(prefix="community-clips-full-") as tmp:
    data=pathlib.Path(tmp)/"data"
    subprocess.run([str(bindir/"initdb"),"-D",str(data),"--auth=trust","--no-locale","--encoding=UTF8","-U","deadlock"],check=True,stdout=subprocess.DEVNULL)
    ctl=[str(bindir/"pg_ctl"),"-D",str(data)]
    subprocess.run(ctl+["-l",str(pathlib.Path(tmp)/"postgres.log"),"-o",f"-k {tmp} -c listen_addresses='' -c shared_preload_libraries=timescaledb -p 5432","-w","start"],check=True,stdout=subprocess.DEVNULL)
    try:
        env["CENTRAL_TEST_DSN"]="postgresql://deadlock@localhost/postgres?host="+urllib.parse.quote(tmp,safe="")
        commands=[
            ("community",["cargo","test","--offline","-p","dl-community","--lib"]),
            ("discord",["cargo","test","--offline","-p","dl-discord","--lib"]),
            ("sqlx",["cargo","test","--offline","-p","dl-community-clips","--test","db","--","--ignored"]),
            ("publisher-http",["cargo","test","--offline","-p","dl-community-clips-publish-bridge","--test","pg_http","--","--ignored"]),
            ("host-test",["cargo","test","--offline","-p","dl-bot","--bin","dl-bot","studio_local_host_auth_and_fanout","--","--nocapture"]),
            ("host-check",["cargo","check","--offline","-p","dl-bot","--all-targets"]),
        ]
        codes=[]
        for suite,argv in commands:
            if len(sys.argv)>2 and suite not in sys.argv[2:]:continue
            name=(sys.argv[1] if len(sys.argv)>1 else "g12-final")+"-"+suite
            with (logs/(name+".log")).open("w") as log:
                log.write("cwd="+str(root)+"\nargv="+repr(argv)+"\nprivate Unix socket, no network listener\n");log.flush()
                rc=subprocess.run(argv,cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT).returncode
                log.write("\nEXIT_CODE="+str(rc)+"\n")
            (logs/(name+".exit")).write_text(str(rc)+"\n")
            codes.append(rc)
    finally:
        subprocess.run(ctl+["-m","fast","-w","stop"],check=True,stdout=subprocess.DEVNULL)

raise SystemExit(1 if any(codes) else 0)

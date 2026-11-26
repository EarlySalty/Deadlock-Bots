"""Run command and persist exit/log under local ignored target; no secret output."""
import pathlib, subprocess, sys, os
root=pathlib.Path(__file__).resolve().parents[3]
logs=root/"target"/"community-clips-verification"
logs.mkdir(parents=True,exist_ok=True)
name=sys.argv[1]
if name not in ("test","clippy","db","broker"): raise SystemExit(2)
cargo="/home/nathanael/.cargo/bin/cargo"
env=os.environ.copy()
env["PATH"]=str(pathlib.Path(cargo).parent)+":"+env.get("PATH","")
env["SQLX_OFFLINE"]="true"
commands={"test":[cargo,"test","-p","dl-community-clips","--offline"],"clippy":[cargo,"clippy","-p","dl-community-clips","--all-targets","--offline","--","-D","warnings"],"db":["bash","scripts/central_test_db.sh",cargo,"test","-p","dl-community-clips","--test","db","--","--ignored"],"broker":[cargo,"check","-p","dl-bot","--offline"]}
(logs/(name+".exit")).unlink(missing_ok=True)
with (logs/(name+".log")).open("w") as log:
    result=subprocess.run(commands[name],cwd=root,env=env,stdout=log,stderr=subprocess.STDOUT)
(logs/(name+".exit")).write_text(str(result.returncode)+"\n")
raise SystemExit(result.returncode)

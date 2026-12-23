#!/usr/bin/env python3
"""Fly the Kestrel hopper over LunCoSim's HTTP command API: climb, hover, land softly.
Reads altitude and fuel, decides, sends thrust on/off. Logs every step as JSON lines."""
import json, sys, time, urllib.request
RESEND=False
PORT=sys.argv[1] if len(sys.argv)>1 else "4177"; LOG=sys.argv[2] if len(sys.argv)>2 else "pilot.jsonl"
TOP=float(sys.argv[3]) if len(sys.argv)>3 else 9.0
A=f"http://127.0.0.1:{PORT}/api/commands"
def post(body):
    r=urllib.request.Request(A,json.dumps(body).encode(),{"content-type":"application/json"})
    return json.load(urllib.request.urlopen(r,timeout=20))
def cmd(name,**p): return post({"type":"ExecuteCommand","command":name,"params":p})
ents=post({"type":"ListEntities"})["data"]["entities"]
eid=lambda n:[e["api_id"] for e in ents if e["name"]==n][0]
LANDER,PLANT=eid("Hopper Lander"),eid("Relay Plant")
def read(api,names):
    d=cmd("ReadPorts",api_id=api,port_names=names)["data"]["ports"]; return {p["name"]:p["value"] for p in d}
log=open(LOG,"w")
def state():
    s=read(LANDER,["position_y","velocity_y","contact"]) ; s.update(read(PLANT,["fuel_kg","thrust_n","piloted","external_throttle","fly"])); return s
def thrust(on): return cmd("SimulateIntent",target=LANDER,intent="thrust",held=on,producer_id=7)
s=state(); ground=1.338
start_phase="settle"; print("start",s)
print(cmd("AcquireControl",target=LANDER,bind_camera=True))
import os
print(cmd("SetCameraFollow",distance_m=float(os.environ.get("CAM_D","17")),height_m=float(os.environ.get("CAM_H","1.2")),yaw_rad=float(os.environ.get("CAM_YAW","0")),pitch_rad=float(os.environ.get("CAM_PITCH","0.06")),mode="stabilized"))
A_NET=0.0
print(cmd("SetEnvironmentLight",bloom_intensity=float(os.environ.get("BLOOM","0.22")),ambient_brightness=float(os.environ.get("AMB","45"))))
phase=start_phase; on=None; t0=time.time(); last=None; hover_n=0
while time.time()-t0<float(sys.argv[4] if len(sys.argv)>4 else 600):
    try: s=state()
    except Exception as e: print("sim gone:",e); break
    h=s["position_y"]-ground; v=s.get("velocity_y")
    if v is None:
        now=time.time(); v=0.0 if last is None else 0.0; last=(now,h)
    if phase=="settle":
        target_v = -max(0.35, min(2.2, 0.45*h)); want = v < target_v
        if s.get("contact",0)>0.5 and abs(v)<0.3:
            hover_n+=1
            if hover_n>12: phase="climb"
    if phase=="climb":
        if on and v>1.0 and h>0.5: A_NET=max(A_NET, v*v/(2*h))          # measured net acceleration under thrust
        want = h + max(v,0)**2/(2*1.62) < TOP and v >= -0.2
        if not want and v<=0.3 and h>1: phase="fall"
    if phase=="fall":
        want=False
        need = v*v/(2*max(A_NET,0.5))                                   # braking distance at full thrust
        if v<0 and h <= need*1.12 + 0.9: phase="brake"
    if phase=="brake":
        want = v < -0.45
        if h<0.9 or v>-0.45: phase="descend"
    if phase=="descend":
        target_v = -max(0.35, min(1.2, 0.5*h)); want = v < target_v
        if s.get("contact",0)>0.5 and h<0.4 and abs(v)<0.3: phase="landed"; want=False
    if want!=on or RESEND: thrust(want); on=want
    rec={"phase":phase,"alt_m":round(h,2),"vy":round(v,2),"thrust":bool(on),"thrust_n":round(s["thrust_n"]),"fuel_kg":round(s["fuel_kg"],3),"piloted":s["piloted"],"ext":s["external_throttle"],"fly":s["fly"]}
    log.write(json.dumps(rec)+"\n"); log.flush()
    if phase=="landed":
        hover_n+=1
        if hover_n>60: break
    time.sleep(0.05)
try: thrust(False); print("end",state(),phase)
except Exception: pass

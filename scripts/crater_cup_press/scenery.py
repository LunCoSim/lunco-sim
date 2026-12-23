"""Scenery for the Crater Cup presentation layer: relief, rocks, outlying structures. Visual only."""
import math, random
random.seed(11)
FLAT=[((-35.0,-5.0),128.0),((-144.0,-13.0),82.0),((30.0,-10.0),90.0)]
def dflat(x,z):
    return min(math.hypot(x-c[0],z-c[1])-r for c,r in FLAT)
def sstep(a,b,t):
    t=max(0.0,min(1.0,(t-a)/(b-a))); return t*t*(3-2*t)
WAVES=[(random.uniform(0,6.283),random.uniform(0,6.283),w,a) for w,a in ((1/210.,5.0),(1/140.,3.2),(1/90.,2.0),(1/55.,1.1),(1/31.,0.55),(1/17.,0.25))]
CRATERS=[]
while len(CRATERS)<70:
    x,z=random.uniform(-720,720),random.uniform(-720,720)
    r=random.choice([7,9,12,12,16,22,30,45])*random.uniform(0.8,1.2)
    if dflat(x,z)>r*1.6+25: CRATERS.append((x,z,r))
RIMPH=[random.uniform(0,6.283) for _ in range(5)]
def height(x,z):
    d=dflat(x,z)
    if d<=0: return -0.25
    f=sstep(0,70,d)
    h=0.018*d
    for ph,dr,w,a in WAVES:
        h+=a*math.sin((x*math.cos(dr)+z*math.sin(dr))*w*6.283+ph)
    h+=6.0
    rr=math.hypot(x+35,z+5); t=math.atan2(z+5,x+35)
    ridge=(0.55+0.25*math.sin(2*t+RIMPH[0])+0.2*math.sin(5*t+RIMPH[1])+0.12*math.sin(9*t+RIMPH[2])+0.08*math.sin(16*t+RIMPH[3]))
    h+=38.0*max(0.1,ridge)*math.exp(-((rr-590)/110.0)**2)
    for cx,cz,r in CRATERS:
        q=math.hypot(x-cx,z-cz)/r
        if q<1.7:
            h+= r*0.2*((q*q-1.0) if q<1.0 else 0.0) + r*0.045*math.exp(-((q-1.05)/0.22)**2)
    return max(-0.25, f*h - 0.25*(1-f))
def terrain():
    step=12.0; n=int(1480/step)+1; x0=-740.0
    pts=[];nrm=[]
    for j in range(n):
        for i in range(n):
            x=x0+i*step; z=x0+j*step; y=height(x,z)
            e=2.0
            nx=height(x-e,z)-height(x+e,z); nz=height(x,z-e)-height(x,z+e); ny=2*e
            l=math.sqrt(nx*nx+ny*ny+nz*nz)
            pts.append((x,y,z)); nrm.append((nx/l,ny/l,nz/l))
    idx=[];cnt=[]
    for j in range(n-1):
        for i in range(n-1):
            a=j*n+i; b=a+1; c=a+n; d=c+1
            if max(pts[a][1],pts[b][1],pts[c][1],pts[d][1])<=-0.24: continue
            idx+=[a,c,d, a,d,b]; cnt+=[3,3]
    used=sorted(set(idx)); remap={o:k for k,o in enumerate(used)}
    P=[pts[o] for o in used]; Nn=[nrm[o] for o in used]; idx=[remap[o] for o in idx]
    return f'''        def Mesh "Relief" (
            prepend apiSchemas = ["MaterialBindingAPI"]
            doc = "Rising ground, craters and the far rim around the flat working site."
        )
        {{
            point3f[] points = [{", ".join("(%.1f, %.2f, %.1f)"%p for p in P)}]
            normal3f[] normals = [{", ".join("(%.3f, %.3f, %.3f)"%q for q in Nn)}] (
                interpolation = "vertex"
            )
            int[] faceVertexIndices = [{", ".join(map(str,idx))}]
            int[] faceVertexCounts = [{", ".join(map(str,cnt))}]
            uniform token subdivisionScheme = "none"
            color3f[] primvars:displayColor = [(0.3, 0.29, 0.27)]
            rel material:binding = </World/Regolith>
        }}''', len(P)

def ico():
    t=(1+5**0.5)/2
    v=[(-1,t,0),(1,t,0),(-1,-t,0),(1,-t,0),(0,-1,t),(0,1,t),(0,-1,-t),(0,1,-t),(t,0,-1),(t,0,1),(-t,0,-1),(-t,0,1)]
    f=[(0,11,5),(0,5,1),(0,1,7),(0,7,10),(0,10,11),(1,5,9),(5,11,4),(11,10,2),(10,7,6),(7,1,8),(3,9,4),(3,4,2),(3,2,6),(3,6,8),(3,8,9),(4,9,5),(2,4,11),(6,2,10),(8,6,7),(9,8,1)]
    v=[tuple(c/math.sqrt(1+t*t) for c in p) for p in v]
    cache={}
    def mid(a,b):
        k=(min(a,b),max(a,b))
        if k not in cache:
            m=[(v[a][i]+v[b][i])/2 for i in range(3)]; l=math.sqrt(sum(c*c for c in m))
            v.append(tuple(c/l for c in m)); cache[k]=len(v)-1
        return cache[k]
    nf=[]
    for a,b,c in f:
        ab,bc,ca=mid(a,b),mid(b,c),mid(c,a); nf+=[(a,ab,ca),(b,bc,ab),(c,ca,bc),(ab,bc,ca)]
    return v,nf
SEGS=[((-43,44),(-40,1)),((-53,2),(-53,-36)),((-30,-3),(-30,-51)),((-40,1),(-53,2)),((-5,8),(-40,1)),((-18,-1),(-30,-3)),((-46,0),(-90,-10)),((-15,33),(-10,10)),((-53,-36),(-53,-44)),((-30,-51),(-36,-51))]
KEEP=[((0,0),31),((-18,-1),13),((-15,33),12),((-46,0),15),((-34,-3),10),((-45,-9),9),((-43,44),15),((-53,-40),10),((-34,-51),17),((56,-27),14),((-144,-13),74),((-78,-46),16),((-98,-78),7),((-12,-118),12),((-72,20),8)]
def dseg(p,a,b):
    ax,az=a;bx,bz=b;px,pz=p; vx,vz=bx-ax,bz-az; t=max(0,min(1,((px-ax)*vx+(pz-az)*vz)/(vx*vx+vz*vz)))
    return math.hypot(px-ax-t*vx,pz-az-t*vz)
def rocks(nrocks=170):
    out=[];k=0;tries=0
    V,F=ico()
    while k<nrocks and tries<60000:
        tries+=1
        a=random.uniform(0,6.283); d=18+abs(random.gauss(0,1))*70
        x=-30+d*math.cos(a); z=-5+d*math.sin(a)
        if d>230: continue
        if any(math.hypot(x-c[0],z-c[1])<r for c,r in KEEP): continue
        ds=min(dseg((x,z),a_,b_) for a_,b_ in SEGS)
        if ds<7: continue
        s=random.choice([0.07,0.09,0.12,0.12,0.16,0.2,0.26,0.34,0.5,0.75])*random.uniform(0.8,1.25)
        if ds>30 and random.random()<0.12: s=random.uniform(0.9,2.2)
        sx,sy,sz=s*random.uniform(0.85,1.5),s*random.uniform(0.5,0.9),s*random.uniform(0.85,1.35)
        rot=random.uniform(0,6.283); ca,sa=math.cos(rot),math.sin(rot)
        gy=max(0.0,height(x,z))
        seeds=[random.uniform(0,6.283) for _ in range(6)]
        P=[]
        for vx,vy,vz in V:
            n=1+0.22*math.sin(3.1*vx+seeds[0])*math.sin(2.7*vy+seeds[1])+0.16*math.sin(5.3*vz+seeds[2])+0.1*math.sin(7.9*vx+4.1*vy+seeds[3])
            n*=random.uniform(0.9,1.1)
            lx,ly,lz=vx*n*sx,vy*n*sy,vz*n*sz
            ly=max(ly,-sy*0.35)
            P.append((x+lx*ca-lz*sa, gy+ly+sy*0.3, z+lx*sa+lz*ca))
        idx=[i for f in F for i in f]
        out.append(f'''            def Mesh "Rock{k:03d}" (
                prepend apiSchemas = ["MaterialBindingAPI"]
            )
            {{
                point3f[] points = [{", ".join("(%.3f, %.3f, %.3f)"%p for p in P)}]
                int[] faceVertexIndices = [{", ".join(map(str,idx))}]
                int[] faceVertexCounts = [{", ".join(["3"]*len(F))}]
                uniform token subdivisionScheme = "none"
                color3f[] primvars:displayColor = [(0.22, 0.21, 0.2)]
                rel material:binding = </World/Regolith>
            }}''')
        k+=1
    return '\n'.join(out),k
def structures():
    items=[("HabitatA","habitat_fsh",(-78,0,-46),35,1.0),("HabitatB","habitat_fsh",(-86,0,-38),125,0.86),("Relay","comms_mast",(-98,0,-78),0,1.0),("Reactor","fsps",(-12,0,-118),20,1.0),("PowerTower","solar_tower",(-72,0,20),-30,1.0)]
    out=[]
    for n,a,p,ry,s in items:
        out.append(f'''        def Xform "{n}" (
            references = @lunco://structures/{a}.usda@
        )
        {{
            custom double3 xformOp:translate = ({p[0]}, {p[1]}, {p[2]})
            custom double3 xformOp:rotateXYZ = (0.0, {ry}, 0.0)
            custom double3 xformOp:scale = ({s}, {s}, {s})
            uniform token[] xformOpOrder = ["xformOp:translate", "xformOp:rotateXYZ", "xformOp:scale"]
        }}''')
    return '\n'.join(out)
def scenery():
    t,nv=terrain(); r,nr=rocks()
    return f'''    def Scope "Scenery" (
        doc = "Seen, not touched: nothing here collides or takes part in the mission."
    )
    {{
{t}
        def Scope "Rocks"
        {{
{r}
        }}
{structures()}
    }}''', nv, nr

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
KEEP=[((-34.4,-51),19),((-36,-20),10),((-24,6),3),((-38.5,11),3),((-39,-15),3),((-26,-12),3),((-21,-40),3),((-47,-63),3),((-58,-30),3),((-12,26),3),((0,0),31),((-18,-1),13),((-15,33),12),((-46,0),15),((-34,-3),10),((-45,-9),9),((-43,44),15),((-53,-40),10),((-34,-51),17),((56,-27),14),((-144,-13),74),((-78,-46),16),((-98,-78),7),((-12,-118),12),((-72,20),8)]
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

def _box(P,I,c,size,ry=0.0):
    cx,cy,cz=c; sx,sy,sz=[q/2 for q in size]; ca,sa=math.cos(ry),math.sin(ry); n=len(P)
    for dx,dy,dz in [(-1,-1,-1),(1,-1,-1),(1,1,-1),(-1,1,-1),(-1,-1,1),(1,-1,1),(1,1,1),(-1,1,1)]:
        x,z=dx*sx,dz*sz; P.append((cx+x*ca-z*sa, cy+dy*sy, cz+x*sa+z*ca))
    for q in [(0,3,2,1),(4,5,6,7),(0,1,5,4),(2,3,7,6),(1,2,6,5),(0,4,7,3)]: I.append([n+k for k in q])
def _strut(P,I,a,b,t):
    """Square strut from a to b, thickness t."""
    ax,ay,az=a;bx,by,bz=b; d=(bx-ax,by-ay,bz-az); L=math.sqrt(sum(q*q for q in d)); d=[q/L for q in d]
    u=(0,1,0) if abs(d[1])<0.9 else (1,0,0)
    e1=(d[1]*u[2]-d[2]*u[1], d[2]*u[0]-d[0]*u[2], d[0]*u[1]-d[1]*u[0]); l=math.sqrt(sum(q*q for q in e1)); e1=[q/l*t/2 for q in e1]
    e2=(d[1]*e1[2]-d[2]*e1[1], d[2]*e1[0]-d[0]*e1[2], d[0]*e1[1]-d[1]*e1[0])
    n=len(P)
    for base in (a,b):
        for s1,s2 in ((-1,-1),(1,-1),(1,1),(-1,1)):
            P.append(tuple(base[i]+s1*e1[i]+s2*e2[i] for i in range(3)))
    for q in [(0,1,5,4),(1,2,6,5),(2,3,7,6),(3,0,4,7),(0,3,2,1),(4,5,6,7)]: I.append([n+k for k in q])
def _mesh(name,P,I,mat,ind=8,doc=None):
    pad=' '*ind
    idx=[i for f in I for i in f]; cnt=[len(f) for f in I]
    return f"""{pad}def Mesh "{name}" (
{pad}    prepend apiSchemas = ["MaterialBindingAPI"]
{pad})
{pad}{{
{pad}    point3f[] points = [{", ".join("(%.3f, %.3f, %.3f)"%p for p in P)}]
{pad}    int[] faceVertexIndices = [{", ".join(map(str,idx))}]
{pad}    int[] faceVertexCounts = [{", ".join(map(str,cnt))}]
{pad}    uniform token subdivisionScheme = "none"
{pad}    uniform bool doubleSided = true
{pad}    rel material:binding = <{mat}>
{pad}}}"""
MASTS=[(-24,6,200),(-38.5,11,160),(-39,-15,20),(-26,-12,-40),(-21,-40,130),(-47,-63,40),(-58,-30,90),(-12,26,180)]
def hardware():
    out=[]
    out.append("""        def Scope "Looks"
        {
            def Material "Lamp"
            {
                token outputs:surface.connect = </World/Scenery/Looks/Lamp/Surface.outputs:surface>
                def Shader "Surface"
                {
                    uniform token info:id = "UsdPreviewSurface"
                    custom color3f inputs:diffuseColor = (1.0, 0.97, 0.9)
                    color3f inputs:emissiveColor = (14.0, 13.2, 11.6)
                    custom token outputs:surface = ""
                }
            }
            def Material "Truss"
            {
                token outputs:surface.connect = </World/Scenery/Looks/Truss/Surface.outputs:surface>
                def Shader "Surface"
                {
                    uniform token info:id = "UsdPreviewSurface"
                    custom color3f inputs:diffuseColor = (0.56, 0.58, 0.6)
                    custom float inputs:roughness = 0.36
                    custom float inputs:metallic = 0.82
                    custom token outputs:surface = ""
                }
            }
            def Material "Radiator"
            {
                token outputs:surface.connect = </World/Scenery/Looks/Radiator/Surface.outputs:surface>
                def Shader "Surface"
                {
                    uniform token info:id = "UsdPreviewSurface"
                    custom color3f inputs:diffuseColor = (0.82, 0.83, 0.84)
                    custom float inputs:roughness = 0.42
                    custom float inputs:metallic = 0.1
                    custom token outputs:surface = ""
                }
            }
        }""")
    # lattice lighting masts
    for k,(x,z,yaw) in enumerate(MASTS):
        P=[];I=[];LP=[];LI=[]
        H=9.5; w0=0.55; w1=0.3; bays=7
        def corner(i,y):
            w=w0+(w1-w0)*y/H; sx=(-1,1,1,-1)[i]; sz=(-1,-1,1,1)[i]; return (x+sx*w,y,z+sz*w)
        for i in range(4): _strut(P,I,corner(i,0),corner(i,H),0.07)
        for b in range(bays):
            y0=H*b/bays; y1=H*(b+1)/bays
            for i in range(4):
                j=(i+1)%4
                _strut(P,I,corner(i,y1),corner(j,y1),0.04)
                _strut(P,I,corner(i,y0) if b%2==0 else corner(j,y0), corner(j,y1) if b%2==0 else corner(i,y1),0.035)
        _box(P,I,(x,0.12,z),(1.6,0.24,1.6))
        ry=math.radians(yaw)
        _box(P,I,(x,H+0.12,z),(1.5,0.12,0.5),ry)
        for o in (-0.5,0,0.5):
            lx,lz=x+o*math.cos(ry),z+o*math.sin(ry)
            _box(P,I,(lx,H-0.12,lz),(0.36,0.3,0.3),ry)
            _box(LP,LI,(lx,H-0.29,lz),(0.3,0.04,0.24),ry)
        out.append(_mesh(f"Mast{k}",P,I,"/World/Scenery/Looks/Truss"))
        out.append(_mesh(f"Mast{k}Lamps",LP,LI,"/World/Scenery/Looks/Lamp"))
    # radiator wall: tilted white panels on a frame
    P=[];I=[];F=[];FI=[]
    bx,bz=-41.0,-20.0
    for i in range(5):
        px=bx+i*2.7
        for j in range(8):
            _box(P,I,(px,1.05+j*0.42,bz),(2.4,0.36,0.05))
        _strut(F,FI,(px-1.25,0,bz),(px-1.25,4.5,bz),0.09); _strut(F,FI,(px+1.25,0,bz),(px+1.25,4.5,bz),0.09)
        _strut(F,FI,(px-1.25,0.1,bz),(px-1.25,2.6,bz-1.6),0.06)
    _strut(F,FI,(bx-1.3,4.5,bz),(bx+4*2.7+1.3,4.5,bz),0.14)
    _strut(F,FI,(bx-1.3,0.7,bz),(bx+4*2.7+1.3,0.7,bz),0.14)
    out.append(_mesh("RadiatorPanels",P,I,"/World/Scenery/Looks/Radiator"))
    out.append(_mesh("RadiatorFrame",F,FI,"/World/Scenery/Looks/Truss"))
    # blast berm around the landing pad, open toward the service road
    cx,cz=-34.4,-51.0; N=72; prof=[(9.6,0.0),(10.8,0.5),(11.8,0.95),(12.7,0.85),(14.4,0.3),(16.0,0.0)]
    P=[];nrm=[];I=[]
    angs=[math.radians(55+ (250*i/N)) for i in range(N+1)]
    for ia,t in enumerate(angs):
        taper=min(1.0, ia/6.0, (N-ia)/6.0)
        for r,h in prof:
            hh=h*taper*(1+0.12*math.sin(9*t)+0.08*math.sin(23*t))
            P.append((cx+r*math.cos(t), hh-0.02, cz+r*math.sin(t)))
    M=len(prof)
    for i in range(N):
        for j in range(M-1):
            a=i*M+j; b=(i+1)*M+j; I.append([a,b,b+1,a+1])
    out.append(_mesh("BlastBerm",P,I,"/World/Regolith"))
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
{hardware()}
    }}''', nv, nr

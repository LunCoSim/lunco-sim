"""Scenery for the Crater Cup presentation layer: relief, rocks, outlying structures. Visual only."""
import math, random
random.seed(11)
FLAT=[((-35.0,-5.0),128.0),((-144.0,-13.0),82.0),((30.0,-10.0),90.0)]
def dflat(x,z):
    return min(math.hypot(x-c[0],z-c[1])-r for c,r in FLAT)
def sstep(a,b,t):
    t=max(0.0,min(1.0,(t-a)/(b-a))); return t*t*(3-2*t)
WAVES=[(random.uniform(0,6.283),random.uniform(0,6.283),w,a) for w,a in ((1/210.,5.0),(1/140.,3.2),(1/90.,2.0),(1/55.,1.1),(1/31.,0.7),(1/17.,0.45),(1/9.,0.22))]
CRATERS=[]
while len(CRATERS)<260:
    x,z=random.uniform(-720,720),random.uniform(-720,720)
    r=random.choice([3,4,4,5,6,7,9,12,12,16,22,30,45])*random.uniform(0.8,1.2)
    if dflat(x,z)>r*1.6+12: CRATERS.append((x,z,r))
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
    step=8.0; n=int(1480/step)+1; x0=-740.0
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
KEEP=[((-66,36),9),((-34.4,-51),19),((-36,-20),10),((-24,6),3),((-38.5,11),3),((-39,-15),3),((-26,-12),3),((-21,-40),3),((-47,-63),3),((-58,-30),3),((-12,26),3),((0,0),31),((-18,-1),13),((-15,33),12),((-46,0),15),((-34,-3),10),((-45,-9),9),((-43,44),15),((-53,-40),10),((-34,-51),17),((56,-27),14),((-144,-13),74),((-78,-46),16),((-98,-78),7),((-12,-118),12),((-72,20),8)]
def dseg(p,a,b):
    ax,az=a;bx,bz=b;px,pz=p; vx,vz=bx-ax,bz-az; t=max(0,min(1,((px-ax)*vx+(pz-az)*vz)/(vx*vx+vz*vz)))
    return math.hypot(px-ax-t*vx,pz-az-t*vz)
def rocks(nrocks=320):
    out=[];k=0;tries=0
    V,F=ico()
    while k<nrocks and tries<60000:
        tries+=1
        near = k>=nrocks-150
        a=random.uniform(0,6.283); d=(7.5+abs(random.gauss(0,1))*16) if near else (18+abs(random.gauss(0,1))*70)
        x,z=((-34.4+d*math.cos(a),-51+d*math.sin(a)) if near else (-30+d*math.cos(a),-5+d*math.sin(a)))
        if d>230: continue
        if any(math.hypot(x-c[0],z-c[1])<r for c,r in KEEP if not (near and abs(c[1]+51)<0.1 and r>16)): continue
        ds=min(dseg((x,z),a_,b_) for a_,b_ in SEGS)
        if ds<(3.4 if near else 7): continue
        s=random.choice([0.07,0.09,0.12,0.12,0.16,0.2,0.26,0.34,0.5,0.75])*random.uniform(0.8,1.25)
        if near: s=s*0.8+0.05
        if ds>30 and random.random()<0.12: s=random.uniform(0.9,2.2)
        sx,sy,sz=s*random.uniform(0.85,1.5),s*random.uniform(0.5,0.9),s*random.uniform(0.85,1.35)
        rot=random.uniform(0,6.283); ca,sa=math.cos(rot),math.sin(rot)
        gy=max(0.0,height(x,z))+(0.08 if near else 0.0)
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
HABLOOK='''            over "Looks"
            {
                over "OpticalGlass"
                {
                    over "Shader"
                    {
                        color3f inputs:emissiveColor = (2.6, 1.7, 0.75)
                    }
                }
            }
            over "Body" (
                prepend apiSchemas = ["MaterialBindingAPI"]
            )
            {
                rel material:binding = </World/PressFinishes/HullWhite>
            }
'''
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
{HABLOOK if a=="habitat_fsh" else ""}        }}''')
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
import os
FLOOD=float(os.environ.get("FLOOD","900000000"))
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
        H=11.0; w0=0.5; w1=0.24; bays=10
        def corner(i,y):
            w=w0+(w1-w0)*y/H; sx=(-1,1,1,-1)[i]; sz=(-1,-1,1,1)[i]; return (x+sx*w,y,z+sz*w)
        for i in range(4): _strut(P,I,corner(i,0),corner(i,H),0.05)
        for b in range(bays):
            y0=H*b/bays; y1=H*(b+1)/bays
            for i in range(4):
                j=(i+1)%4
                _strut(P,I,corner(i,y1),corner(j,y1),0.028)
                _strut(P,I,corner(i,y0) if b%2==0 else corner(j,y0), corner(j,y1) if b%2==0 else corner(i,y1),0.024)
        _box(P,I,(x,0.12,z),(1.6,0.24,1.6))
        ry=math.radians(yaw)
        _box(P,I,(x,H+0.12,z),(1.5,0.12,0.5),ry)
        for o in (-0.5,0,0.5):
            lx,lz=x+o*math.cos(ry),z+o*math.sin(ry)
            _box(P,I,(lx,H-0.12,lz),(0.36,0.3,0.3),ry)
            _box(LP,LI,(lx,H-0.29,lz),(0.3,0.04,0.24),ry)
        out.append(_mesh(f"Mast{k}",P,I,"/World/Scenery/Looks/Truss"))
        out.append(_mesh(f"Mast{k}Lamps",LP,LI,"/World/Scenery/Looks/Lamp"))
        out.append(f'''        def SphereLight "Mast{k}Light" (
            prepend apiSchemas = ["ShadowAPI", "LunCoLightAPI"]
        )
        {{
            float inputs:intensity = {FLOOD}
            float inputs:radius = 0.2
            bool inputs:shadow:enable = false
            color3f inputs:color = (1.0, 0.9, 0.74)
            float lunco:light:range = 46.0
            double3 xformOp:translate = ({x}, {H-0.7}, {z})
            uniform token[] xformOpOrder = ["xformOp:translate"]
        }}''')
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

def _tube(P,I,pts,r,sides=6):
    """Thin round tube along a polyline."""
    n0=len(P); rings=[]
    for k,p in enumerate(pts):
        a=pts[max(0,k-1)]; b=pts[min(len(pts)-1,k+1)]
        d=[b[i]-a[i] for i in range(3)]; L=math.sqrt(sum(q*q for q in d)) or 1; d=[q/L for q in d]
        u=(0,1,0) if abs(d[1])<0.9 else (1,0,0)
        e1=[d[1]*u[2]-d[2]*u[1], d[2]*u[0]-d[0]*u[2], d[0]*u[1]-d[1]*u[0]]; l=math.sqrt(sum(q*q for q in e1)); e1=[q/l for q in e1]
        e2=[d[1]*e1[2]-d[2]*e1[1], d[2]*e1[0]-d[0]*e1[2], d[0]*e1[1]-d[1]*e1[0]]
        ring=[]
        for sI in range(sides):
            t=6.283*sI/sides
            P.append(tuple(p[i]+r*(math.cos(t)*e1[i]+math.sin(t)*e2[i]) for i in range(3))); ring.append(len(P)-1)
        rings.append(ring)
    for k in range(len(rings)-1):
        for sI in range(sides):
            a,b=rings[k][sI],rings[k][(sI+1)%sides]; c,d=rings[k+1][(sI+1)%sides],rings[k+1][sI]
            I.append([a,b,c,d])
def _cable(P,I,a,b,r=0.035,sag=0.0):
    """Cable lying on the ground from a to b, wandering a little."""
    L=math.hypot(b[0]-a[0],b[1]-a[1]); n=max(6,int(L/1.2)); pts=[]
    px,pz=-(b[1]-a[1])/L,(b[0]-a[0])/L; ph=random.uniform(0,6.283); amp=random.uniform(0.25,0.7)
    for k in range(n+1):
        t=k/n; w=math.sin(t*math.pi)*amp*(math.sin(t*7+ph)+0.5*math.sin(t*17+ph*2))
        pts.append((a[0]+(b[0]-a[0])*t+px*w, r*0.9, a[1]+(b[1]-a[1])*t+pz*w))
    _tube(P,I,pts,r,5)
def _ladder(P,I,x,z,h,ry,w=0.42):
    ca,sa=math.cos(ry),math.sin(ry)
    for s in (-1,1):
        _strut(P,I,(x+s*w/2*ca,0.0,z+s*w/2*sa),(x+s*w/2*ca,h,z+s*w/2*sa),0.035)
    y=0.3
    while y<h:
        _strut(P,I,(x-w/2*ca,y,z-w/2*sa),(x+w/2*ca,y,z+w/2*sa),0.022); y+=0.3
def _railring(P,I,cx,cz,r,y,n=14,h=1.05):
    pts=[(cx+r*math.cos(6.283*k/n),cz+r*math.sin(6.283*k/n)) for k in range(n)]
    for k in range(n):
        a=pts[k]; b=pts[(k+1)%n]
        _strut(P,I,(a[0],y,a[1]),(a[0],y+h,a[1]),0.03)
        _strut(P,I,(a[0],y+h,a[1]),(b[0],y+h,b[1]),0.03)
        _strut(P,I,(a[0],y+h*0.5,a[1]),(b[0],y+h*0.5,b[1]),0.022)
def detail():
    out=[]
    out.append("""        def Scope "DetailLooks"
        {
            def Material "Cable"
            {
                token outputs:surface.connect = </World/Scenery/DetailLooks/Cable/Surface.outputs:surface>
                def Shader "Surface"
                {
                    uniform token info:id = "UsdPreviewSurface"
                    custom color3f inputs:diffuseColor = (0.035, 0.035, 0.04)
                    custom float inputs:roughness = 0.7
                    custom float inputs:metallic = 0.0
                    custom token outputs:surface = ""
                }
            }
            def Material "Track" (
                prepend references = </World/Regolith>
            )
            {
                over "Shader"
                {
                    color3f inputs:colorA = (0.16, 0.15, 0.15)
                    custom color3f inputs:albedo = (0.06, 0.058, 0.055)
                }
            }
        }""")
    # power and data cables on the ground between equipment
    P=[];I=[]
    runs=[((-45,-9),(-41,-19.3)),((-41,-19.3),(-30,-20)),((-45,-9),(-46,-2)),((-34,-3),(-38.5,10.6)),((-46,5),(-38.5,10.6)),((-38.5,10.6),(-24,6)),((-24,6),(-19,2)),((-39,-15),(-34,-9)),((-26,-12),(-31,-8)),((-45,-9),(-58,-30)),((-58,-30),(-72,-42)),((-21,-40),(-28,-49)),((-47,-63),(-40,-56)),((-46,-4),(-80,-8)),((-46.6,-4.4),(-80.5,-9.2)),((-45.4,-3.6),(-79.5,-6.8)),((-12,26),(-15,30)),((-24,6),(-12,26))]
    for a,b in runs: _cable(P,I,a,b,random.choice([0.03,0.04,0.05]))
    out.append(_mesh("Cables",P,I,"/World/Scenery/DetailLooks/Cable"))
    # ladders, handrails and a service platform on the retort and tanks
    P=[];I=[]
    for tz in (-6.7,0.8):
        tx=-33.9
        _ladder(P,I,tx+1.33,tz,3.0,0.0)
        for s in (-1,1):
            _strut(P,I,(tx-0.35,2.98,tz+s*1.6),(tx+0.35,2.98,tz+s*1.6),0.03)
        for dx in (-0.35,0.35):
            _strut(P,I,(tx+dx,2.98,tz-1.6),(tx+dx,2.98,tz+1.6),0.03)
            for zz in (-1.6,-0.8,0,0.8,1.6): _strut(P,I,(tx+dx,2.98,tz+zz),(tx+dx,3.75,tz+zz),0.025)
            _strut(P,I,(tx+dx,3.75,tz-1.6),(tx+dx,3.75,tz+1.6),0.028)
    out.append(_mesh("Access",P,I,"/World/Scenery/Looks/Truss"))
    # small cargo: crates and cable drums beside the masts
    P=[];I=[]
    for (x,z,_) in MASTS:
        for k in range(random.randint(1,3)):
            a=random.uniform(0,6.283); d=random.uniform(1.6,3.0); s=random.uniform(0.45,0.9)
            _box(P,I,(x+d*math.cos(a),s*0.35,z+d*math.sin(a)),(s,s*0.7,s*0.75),random.uniform(0,3.1))
    out.append(_mesh("Crates",P,I,"/World/Scenery/Looks/Radiator"))
    # wheel tracks pressed into the regolith along the haul roads
    P=[];I=[]
    for a,b in SEGS[:5]+[((-30,-3),(-34,-3)),((-46,6),(-43,40))]:
        L=math.hypot(b[0]-a[0],b[1]-a[1]); n=max(4,int(L/2.0)); px,pz=-(b[1]-a[1])/L,(b[0]-a[0])/L
        for off in (-1.05,1.05,-1.35,0.8):
            ph=random.uniform(0,6.283); w=random.uniform(0.16,0.3)
            for k in range(n):
                t0,t1=k/n,(k+1)/n; q=[]
                for t in (t0,t1):
                    wob=0.25*math.sin(t*9+ph)+0.12*math.sin(t*23+ph*1.7)
                    cx=a[0]+(b[0]-a[0])*t+px*(off+wob); cz=a[1]+(b[1]-a[1])*t+pz*(off+wob)
                    q.append(((cx-px*w/2,0.012,cz-pz*w/2),(cx+px*w/2,0.012,cz+pz*w/2)))
                n0=len(P); P+= [q[0][0],q[0][1],q[1][1],q[1][0]]; I.append([n0,n0+3,n0+2,n0+1])
    out.append(_mesh("WheelTracks",P,I,"/World/Scenery/DetailLooks/Track"))
    return '\n'.join(out)

def _lathe_mesh(name,profile,origin,axis=(0,1,0),segs=40,mat="/World/Scenery/Looks/Truss",ind=8):
    """Surface of revolution with smooth normals. profile: [(r,h)] along the axis from origin."""
    ax=axis; L=math.sqrt(sum(q*q for q in ax)); ax=[q/L for q in ax]
    u=(0,1,0) if abs(ax[1])<0.9 else (1,0,0)
    e1=[ax[1]*u[2]-ax[2]*u[1], ax[2]*u[0]-ax[0]*u[2], ax[0]*u[1]-ax[1]*u[0]]; l=math.sqrt(sum(q*q for q in e1)); e1=[q/l for q in e1]
    e2=[ax[1]*e1[2]-ax[2]*e1[1], ax[2]*e1[0]-ax[0]*e1[2], ax[0]*e1[1]-ax[1]*e1[0]]
    P=[];N=[];I=[]
    for k,(r,h) in enumerate(profile):
        a=profile[max(0,k-1)]; b=profile[min(len(profile)-1,k+1)]
        dr,dh=b[0]-a[0],b[1]-a[1]; ll=math.hypot(dr,dh) or 1; nr,nh=dh/ll,-dr/ll
        for sI in range(segs):
            t=6.283185*sI/segs; c,sn=math.cos(t),math.sin(t)
            rad=[c*e1[i]+sn*e2[i] for i in range(3)]
            P.append(tuple(origin[i]+r*rad[i]+h*ax[i] for i in range(3)))
            N.append(tuple(nr*rad[i]+nh*ax[i] for i in range(3)))
    for k in range(len(profile)-1):
        for sI in range(segs):
            a=k*segs+sI; b=k*segs+(sI+1)%segs; I.append([a,b,b+segs,a+segs])
    pad=' '*ind; idx=[i for f in I for i in f]
    return f"""{pad}def Mesh "{name}" (
{pad}    prepend apiSchemas = ["MaterialBindingAPI"]
{pad})
{pad}{{
{pad}    point3f[] points = [{", ".join("(%.3f, %.3f, %.3f)"%p for p in P)}]
{pad}    normal3f[] normals = [{", ".join("(%.3f, %.3f, %.3f)"%q for q in N)}] (
{pad}        interpolation = "vertex"
{pad}    )
{pad}    int[] faceVertexIndices = [{", ".join(map(str,idx))}]
{pad}    int[] faceVertexCounts = [{", ".join(["4"]*len(I))}]
{pad}    uniform token subdivisionScheme = "none"
{pad}    uniform bool doubleSided = true
{pad}    rel material:binding = <{mat}>
{pad}}}"""
def _truss_conveyor(P,I,TP,TI,a,b,w=0.34):
    """Enclosed screw tube inside a triangular lattice gantry from a to b."""
    _tube(TP,TI,[a,b],0.17,10)
    d=[b[i]-a[i] for i in range(3)]; L=math.sqrt(sum(q*q for q in d)); d=[q/L for q in d]
    side=[-d[2],0,d[0]]; l=math.hypot(side[0],side[2]) or 1; side=[q/l for q in side]
    up=[d[1]*side[2]-d[2]*side[1], d[2]*side[0]-d[0]*side[2], d[0]*side[1]-d[1]*side[0]]
    if up[1]<0: up=[-q for q in up]
    offs=[[side[i]*w-up[i]*w*0.6 for i in range(3)],[-side[i]*w-up[i]*w*0.6 for i in range(3)],[up[i]*w*0.95 for i in range(3)]]
    n=max(4,int(L/0.55))
    def pt(o,t): return tuple(a[i]+d[i]*L*t+o[i] for i in range(3))
    for o in offs: _strut(P,I,pt(o,0),pt(o,1),0.04)
    for k in range(n):
        t0,t1=k/n,(k+1)/n
        for j in range(3):
            o1,o2=offs[j],offs[(j+1)%3]
            _strut(P,I,pt(o1,t0),pt(o2,t0),0.022)
            _strut(P,I,pt(o1,t0),pt(o2,t1),0.022)
    for o in offs[:2]: _strut(P,I,pt(o,1),pt(offs[2],1),0.022)
    # support bents
    for t in (0.33,0.66):
        c=pt([0,0,0],t)
        if c[1]>0.9:
            for sgn in (-1,1):
                _strut(P,I,pt(offs[0] if sgn>0 else offs[1],t),(c[0]+sgn*side[0]*0.9,0.26,c[2]+sgn*side[2]*0.9),0.05)
            _strut(P,I,(c[0]+side[0]*0.9,0.3,c[2]+side[2]*0.9),(c[0]-side[0]*0.9,0.3,c[2]-side[2]*0.9),0.04)
def plant():
    """The water plant's retort and screw conveyors as flight-scale geometry; the plain drums are hidden in the layer."""
    out=[]; ox,oz=-46.0,0.0; cx,cz=ox,oz+0.3
    shell=[(0.0,0.5),(0.7,0.52),(1.2,0.66),(1.42,0.86),(1.47,1.05),(1.47,3.95),(1.44,4.2),(1.3,4.46),(1.02,4.68),(0.62,4.83),(0.36,4.88),(0.36,5.08),(0.43,5.08),(0.43,5.17),(0.0,5.17)]
    out.append(_lathe_mesh("RetortShell",shell,(cx,0,cz),segs=48))
    out.append(_lathe_mesh("RetortSkirt",[(1.36,0.26),(1.36,0.3),(1.2,0.34),(1.18,0.9)],(cx,0,cz),segs=48))
    for k,y in enumerate((1.25,1.95,2.65,3.35,3.95)):
        out.append(_lathe_mesh(f"RetortRing{k}",[(1.47,y-0.05),(1.57,y-0.05),(1.57,y+0.05),(1.47,y+0.05)],(cx,0,cz),segs=48))
    P=[];I=[]
    for k in range(24):
        t=6.283185*k/24; x=cx+1.5*math.cos(t); z=cz+1.5*math.sin(t)
        _strut(P,I,(x,1.3,z),(x,3.9,z),0.045)
    # nozzles with flanges
    for ang,y,ln in ((0.6,1.6,0.5),(2.4,2.9,0.45),(3.6,1.4,0.55),(4.6,3.5,0.4),(5.5,2.2,0.5)):
        dx,dz=math.cos(ang),math.sin(ang)
        _tube(P,I,[(cx+1.4*dx,y,cz+1.4*dz),(cx+(1.47+ln)*dx,y,cz+(1.47+ln)*dz)],0.11,10)
        _tube(P,I,[(cx+(1.47+ln-0.05)*dx,y,cz+(1.47+ln-0.05)*dz),(cx+(1.47+ln)*dx,y,cz+(1.47+ln)*dz)],0.19,12)
    # deck with brackets
    for k in range(16):
        t=6.283185*k/16; t2=6.283185*(k+1)/16
        for r in (1.62,1.9,2.2):
            _strut(P,I,(cx+r*math.cos(t),4.1,cz+r*math.sin(t)),(cx+r*math.cos(t2),4.1,cz+r*math.sin(t2)),0.05)
        _strut(P,I,(cx+1.5*math.cos(t),4.1,cz+1.5*math.sin(t)),(cx+2.2*math.cos(t),4.1,cz+2.2*math.sin(t)),0.04)
        _strut(P,I,(cx+1.5*math.cos(t),3.45,cz+1.5*math.sin(t)),(cx+2.15*math.cos(t),4.08,cz+2.15*math.sin(t)),0.03)
    _railring(P,I,cx,cz,2.2,4.12,16,1.0)
    # caged ladder up to the deck
    lx,lz=cx+2.25,cz
    _ladder(P,I,lx,lz,4.15,math.pi/2)
    for y in (2.2,2.85,3.5,4.1):
        for k in range(8):
            t0=-math.pi/2+math.pi*k/8; t1=-math.pi/2+math.pi*(k+1)/8
            _strut(P,I,(lx+0.36*math.cos(t0),y,lz+0.36*math.sin(t0)),(lx+0.36*math.cos(t1),y,lz+0.36*math.sin(t1)),0.022)
    out.append(_mesh("RetortFittings",P,I,"/World/Scenery/Looks/Truss"))
    # conveyors
    P=[];I=[];TP=[];TI=[]
    fa=(ox+4.72,0.95,oz+1.55); fb=(ox+1.2,3.1,oz+0.78)
    ra=(ox-0.95,0.7,oz+1.86); rb=(ox-5.65,2.16,oz+2.52)
    _truss_conveyor(P,I,TP,TI,fa,fb); _truss_conveyor(P,I,TP,TI,ra,rb)
    # feed hopper at the low end, drive housings at the ends
    hx,hz=fa[0]+0.25,fa[2]+0.1
    for sx,sz in ((-1,-1),(1,-1),(1,1),(-1,1)):
        _strut(P,I,(hx+sx*0.75,0.26,hz+sz*0.75),(hx+sx*0.75,2.1,hz+sz*0.75),0.06)
        _strut(P,I,(hx+sx*0.75,2.1,hz+sz*0.75),(hx+(1 if sx<0 else -1)*0.0+sx*0.75*(-1 if False else 1),2.1,hz-sz*0.75),0.045)
        _strut(P,I,(hx-0.75,2.1,hz+sz*0.75),(hx+0.75,2.1,hz+sz*0.75),0.045)
    _box(TP,TI,(fb[0]-0.1,fb[1]+0.12,fb[2]),(0.5,0.42,0.42),0.3); _box(TP,TI,(rb[0]-0.2,rb[1]+0.05,rb[2]),(0.55,0.42,0.42),0.2)
    out.append(_mesh("ConveyorTruss",P,I,"/World/Scenery/Looks/Truss"))
    out.append(_mesh("ConveyorTubes",TP,TI,"/World/Scenery/Looks/Radiator"))
    out.append(_lathe_mesh("FeedHopper",[(0.2,1.05),(0.95,2.0),(0.98,2.6),(1.02,2.6),(1.02,2.66),(0.9,2.66)],(hx,0,hz),segs=4,mat="/World/Scenery/Looks/Radiator"))
    return '\n'.join(out)
def dish():
    """A ten-metre tracking dish on high ground: the base's link home."""
    out=[]; bx,bz=-66.0,36.0
    P=[];I=[]
    _box(P,I,(bx,0.3,bz),(4.2,0.6,4.2),0.4)
    for sx,sz in ((-1,-1),(1,-1),(1,1),(-1,1)):
        _strut(P,I,(bx+sx*1.7,0.6,bz+sz*1.7),(bx+sx*0.5,6.2,bz+sz*0.5),0.16)
    for y0,y1,w0,w1 in ((0.6,2.5,1.7,1.3),(2.5,4.4,1.3,0.9),(4.4,6.2,0.9,0.5)):
        c=[(-1,-1),(1,-1),(1,1),(-1,1)]
        for k in range(4):
            a,b=c[k],c[(k+1)%4]
            _strut(P,I,(bx+a[0]*w1,y1,bz+a[1]*w1),(bx+b[0]*w1,y1,bz+b[1]*w1),0.07)
            _strut(P,I,(bx+a[0]*w0,y0,bz+a[1]*w0),(bx+b[0]*w1,y1,bz+b[1]*w1),0.06)
    out.append(_lathe_mesh("DishBearing",[(0.0,6.2),(1.1,6.2),(1.1,6.9),(0.7,7.0),(0.0,7.0)],(bx,0,bz),segs=24))
    ax=(0.5,0.6,0.62); L=math.sqrt(sum(q*q for q in ax)); ax=tuple(q/L for q in ax)
    hub=(bx+ax[0]*1.4,7.6+ax[1]*1.4,bz+ax[2]*1.4)
    R=5.2; f=4.2
    prof=[(r,r*r/(4*f)) for r in [R*k/14 for k in range(15)]]
    out.append(_lathe_mesh("DishReflector",prof+[(R,R*R/(4*f)+0.06)],hub,ax,segs=56,mat="/World/Scenery/Looks/Radiator"))
    # backing ribs, quadripod and subreflector
    u=(0,1,0); e1=[ax[1]*u[2]-ax[2]*u[1], ax[2]*u[0]-ax[0]*u[2], ax[0]*u[1]-ax[1]*u[0]]; l=math.sqrt(sum(q*q for q in e1)); e1=[q/l for q in e1]
    e2=[ax[1]*e1[2]-ax[2]*e1[1], ax[2]*e1[0]-ax[0]*e1[2], ax[0]*e1[1]-ax[1]*e1[0]]
    def at(r,t,h): return tuple(hub[i]+r*(math.cos(t)*e1[i]+math.sin(t)*e2[i])+h*ax[i] for i in range(3))
    for k in range(16):
        t=6.283185*k/16
        _strut(P,I,at(0.6,t,-1.3),at(R*0.96,t,R*R*0.92/(4*f)-0.12),0.06)
        _strut(P,I,at(0.6,t,-1.3),at(0.6,6.283185*(k+1)/16,-1.3),0.06)
        _strut(P,I,at(R*0.6,t,R*R*0.36/(4*f)-0.1),at(R*0.6,6.283185*(k+1)/16,R*R*0.36/(4*f)-0.1),0.04)
    for k in range(4):
        t=0.785+1.5708*k
        _strut(P,I,at(R*0.7,t,R*R*0.49/(4*f)),at(0.35,t,f*0.92),0.07)
    _strut(P,I,(bx,7.0,bz),at(0.0,0,-1.3),0.5)
    out.append(_mesh("DishStructure",P,I,"/World/Scenery/Looks/Truss"))
    out.append(_lathe_mesh("DishSubreflector",[(0.0,f*0.9),(0.55,f*0.93),(0.6,f*0.98),(0.0,f*1.0)],hub,ax,segs=24,mat="/World/Scenery/Looks/Radiator"))
    return '\n'.join(out)
def lander():
    """Visual rebuild of the hopper lander, authored inside the lander so it flies with it.
    The original collision shapes stay; only what is seen changes."""
    out=[]; LK="/World/HopperLander/PressLooks"; FOIL="/World/RangeFinishes/Foil"; MET="/World/Scenery/Looks/Truss"
    def look(n,c,r,m,e=None):
        em=f"\n                custom color3f inputs:emissiveColor = ({e[0]}, {e[1]}, {e[2]})" if e else ""
        return f"""            def Material "{n}"
            {{
                token outputs:surface.connect = <{LK}/{n}/Surface.outputs:surface>
                def Shader "Surface"
                {{
                    uniform token info:id = "UsdPreviewSurface"
                    custom color3f inputs:diffuseColor = ({c[0]}, {c[1]}, {c[2]})
                    custom float inputs:roughness = {r}
                    custom float inputs:metallic = {m}{em}
                    custom token outputs:surface = ""
                }}
            }}"""
    out.append('        def Scope "PressLooks"\n        {\n'+'\n'.join([
        look("White",(0.84,0.84,0.82),0.6,0.0), look("Engine",(0.17,0.14,0.13),0.32,0.9),
        look("Dark",(0.05,0.05,0.06),0.7,0.2), look("Beacon",(1.0,0.95,0.85),0.4,0.0,(18,17,15))])+'\n        }')
    S=0.70710678
    # bus: eight-sided, foil wrapped, with a white equipment ring and a metal deck
    out.append(_lathe_mesh("PressBus",[(0.0,-0.56),(0.78,-0.56),(0.9,-0.42),(0.9,0.36),(0.0,0.36)],(0,0,0),segs=8,mat=FOIL))
    out.append(_lathe_mesh("PressBay",[(0.9,0.36),(0.96,0.38),(0.96,0.58),(0.9,0.6),(0.0,0.6)],(0,0,0),segs=16,mat=LK+"/White"))
    out.append(_lathe_mesh("PressDeck",[(0.0,0.6),(1.5,0.6),(1.54,0.62),(1.54,0.68),(1.5,0.7),(1.46,0.66),(0.0,0.66)],(0,0,0),segs=40,mat=MET))
    out.append(_lathe_mesh("PressAdapter",[(0.5,0.65),(0.5,0.78),(0.56,0.8),(0.56,0.84),(0.44,0.84),(0.44,0.65)],(0,0,0),segs=32,mat=MET))
    out.append(_lathe_mesh("PressCargo",[(0.44,0.84),(0.47,0.86),(0.47,1.22),(0.4,1.34),(0.22,1.42),(0.0,1.44)],(0,0,0),segs=32,mat=FOIL))
    # four propellant tanks: white capsules with straps, outside the bus
    cap=[(0.0,-0.52)]+[(0.36*math.sin(a),-0.16-0.36*math.cos(a)) for a in [1.5708*k/7 for k in range(1,8)]]
    cap+=[(0.36*math.cos(a),0.2+0.36*math.sin(a)) for a in [1.5708*k/7 for k in range(0,7)]]+[(0.0,0.56)]
    P=[];I=[]
    for k,(tx,tz) in enumerate(((1.18,0),(-1.18,0),(0,1.18),(0,-1.18))):
        out.append(_lathe_mesh(f"PressTank{k}",cap,(tx,0.02,tz),segs=28,mat=LK+"/White"))
        for j,y in enumerate((-0.1,0.22)):
            out.append(_lathe_mesh(f"PressStrap{k}{j}",[(0.362,y-0.03),(0.375,y-0.03),(0.375,y+0.03),(0.362,y+0.03)],(tx,0.0,tz),segs=28,mat=MET))
        nx,nz=(tx/1.18,tz/1.18)
        for y in (-0.3,0.3):
            _strut(P,I,(nx*0.8,y,nz*0.8),(nx*0.9,y,nz*0.9),0.09)
        _tube(P,I,[(tx,0.56,tz),(tx,0.6,tz)],0.07,8)                                 # hung from the deck
        _tube(P,I,[(tx,-0.5,tz),(tx,-0.57,tz),(nx*0.74,-0.57,nz*0.74)],0.028,6)      # feed line to the engine
    # engine: bell nozzle on a thrust cone, with four small attitude engines beside it
    bell=[(0.11,-0.56),(0.1,-0.6),(0.13,-0.66),(0.2,-0.74),(0.28,-0.83),(0.35,-0.92),(0.4,-1.0),(0.43,-1.08),(0.445,-1.08)]
    out.append(_lathe_mesh("PressNozzle",bell,(0,0,0),segs=36,mat=LK+"/Engine"))
    out.append(_lathe_mesh("PressThrustCone",[(0.6,-0.56),(0.3,-0.63),(0.2,-0.63),(0.2,-0.56)],(0,0,0),segs=24,mat=MET))
    for k,(sx,sz) in enumerate(((1,0),(-1,0),(0,1),(0,-1))):
        out.append(_lathe_mesh(f"PressVernier{k}",[(0.035,-0.56),(0.03,-0.6),(0.07,-0.72),(0.078,-0.72)],(sx*0.62,0,sz*0.62),segs=14,mat=LK+"/Engine"))
    # legs: telescoping main strut, two braces, dished footpad
    Q=0.95
    for k,(sx,sz) in enumerate(((1,1),(1,-1),(-1,-1),(-1,1))):
        T=(sx*Q,0.6,sz*Q); Bt=(sx*Q,-0.56,sz*Q)
        _tube(P,I,[T,Bt],0.05,10)                                                   # corner post of the frame
        _tube(P,I,[(sx*0.6,-0.5,sz*0.6),Bt],0.04,8); _tube(P,I,[(sx*0.62,0.3,sz*0.62),(sx*Q,0.3,sz*Q)],0.035,8)
        nxt=((1,-1),(-1,-1),(-1,1),(1,1))[k]
        _tube(P,I,[Bt,(nxt[0]*Q,-0.56,nxt[1]*Q)],0.04,8)                            # lower ring under the tanks
        A=(sx*Q,0.46,sz*Q); F=(sx*1.45,-1.13,sz*1.45)
        d=tuple(F[i]-A[i] for i in range(3)); Ln=math.sqrt(sum(q*q for q in d))
        K=tuple(A[i]+d[i]*0.6 for i in range(3))
        out.append(_lathe_mesh(f"PressLegUpper{k}",[(0.0,-0.06),(0.075,-0.06),(0.075,Ln*0.56),(0.092,Ln*0.56),(0.092,Ln*0.62),(0.0,Ln*0.62)],A,d,segs=20,mat=LK+"/White"))
        out.append(_lathe_mesh(f"PressLegLower{k}",[(0.048,Ln*0.62),(0.048,Ln)],A,d,segs=16,mat=MET))
        out.append(_lathe_mesh(f"PressLegHinge{k}",[(0.0,-0.09),(0.07,-0.09),(0.07,0.09),(0.0,0.09)],A,(sx,0,-sz),segs=14,mat=MET))
        _tube(P,I,[Bt,K],0.036,8)                                                   # lower strut to the knee
        for B in ((sx*Q,-0.56,sz*0.25),(sx*0.25,-0.56,sz*Q)):
            _tube(P,I,[B,K],0.026,6)
        out.append(_lathe_mesh(f"PressPad{k}",[(0.0,-1.27),(0.27,-1.27),(0.36,-1.2),(0.37,-1.16),(0.3,-1.17),(0.1,-1.14),(0.0,-1.1)],(sx*1.45,0,sz*1.45),segs=24,mat=FOIL))
        # attitude thruster quad bolted to the deck corner
        c=(sx*1.0,0.8,sz*1.0)
        _box(P,I,c,(0.22,0.2,0.22),0.785)
        for q,axv in enumerate(((0,1,0),(sx*S,0,sz*S),(sx*S,0,-sz*S),(-sx*S,0,sz*S))):
            out.append(_lathe_mesh(f"PressRcs{k}{q}",[(0.02,0.08),(0.055,0.2),(0.06,0.2)],c,axv,segs=10,mat=LK+"/Engine"))
    # deck equipment: avionics boxes, star trackers, omni antennas, landing radar
    BP=[];BI=[]
    for (x,z,a,b,c_,ry) in ((0.62,0.5,0.42,0.26,0.3,0.6),(-0.72,0.25,0.34,0.2,0.4,-0.3),(-0.3,-0.74,0.5,0.22,0.28,0.2)):
        _box(BP,BI,(x,0.65+b/2,z),(a,b,c_),ry)
    out.append(_mesh("PressAvionics",BP,BI,LK+"/White"))
    DP=[];DI=[]
    _box(DP,DI,(-0.6,0.74,-0.5),(0.14,0.18,0.14),0.5); _box(DP,DI,(0.2,0.74,0.82),(0.14,0.18,0.14),0.1)   # star trackers
    _box(DP,DI,(0.0,-0.5,-0.82),(0.34,0.1,0.22),0.0)                                                     # landing radar
    out.append(_mesh("PressSensors",DP,DI,LK+"/Dark"))
    _strut(P,I,(-0.86,0.65,-0.3),(-0.86,1.5,-0.3),0.025); _strut(P,I,(-0.2,0.65,0.9),(-0.2,1.3,0.9),0.025)
    # high-gain dish on a boom
    hb=(0.84,1.5,-0.5); _tube(P,I,[(0.62,0.65,-0.36),(0.84,1.3,-0.5),hb],0.035,6)
    hax=(0.35,0.75,-0.56)
    out.append(_lathe_mesh("PressDish",[(r,r*r/0.9) for r in [0.42*k/8 for k in range(9)]]+[(0.43,0.42*0.42/0.9)],hb,hax,segs=28,mat=LK+"/White"))
    L=math.sqrt(sum(q*q for q in hax)); ha=[q/L for q in hax]
    _strut(P,I,hb,tuple(hb[i]+ha[i]*0.36 for i in range(3)),0.03)
    out.append(_mesh("PressStructure",P,I,MET))
    # landing lights at the foot of each corner post
    LP=[];LI=[]
    for sx,sz in ((1,1),(1,-1),(-1,-1),(-1,1)):
        _box(LP,LI,(sx*Q,-0.63,sz*Q),(0.09,0.05,0.09),0.785)
    out.append(_mesh("PressLights",LP,LI,LK+"/Beacon"))
    return '\n'.join(out)
def ground():
    """Low relief laid over the flat working site: hummocks, craterlets and their rims.
    Drops out of sight on pads, roads and around buildings, which stay graded and flat."""
    rnd=random.Random(29); cx0,cz0,half,step=-34.4,-51.0,76.0,0.5; n=int(2*half/step)+1
    cr=[]
    while len(cr)<420:
        x,z=cx0+rnd.uniform(-half,half),cz0+rnd.uniform(-half,half)
        r=rnd.choice([0.35,0.45,0.6,0.6,0.8,1.0,1.0,1.4,1.9,2.6,3.6,5.0])*rnd.uniform(0.8,1.25)
        cr.append((x,z,r,rnd.uniform(0.5,1.0)))
    cell=6.0; grid={}
    for c in cr:
        for gx in range(int((c[0]-c[2]*1.8)//cell),int((c[0]+c[2]*1.8)//cell)+1):
            for gz in range(int((c[1]-c[2]*1.8)//cell),int((c[1]+c[2]*1.8)//cell)+1):
                grid.setdefault((gx,gz),[]).append(c)
    wv=[(rnd.uniform(0,6.283),rnd.uniform(0,6.283),w,a) for w,a in ((1/23.,0.05),(1/13.,0.035),(1/7.,0.025),(1/3.7,0.014),(1/1.9,0.008),(1/1.1,0.005))]
    def clear(x,z):
        d=min([math.hypot(x-c[0],z-c[1])-r for c,r in KEEP if not (abs(c[1]+51)<0.1 and r>16)]+[dseg((x,z),a_,b_)-2.6 for a_,b_ in SEGS]+[math.hypot(x+34.4,z+51.0)-6.5])
        e=half-max(abs(x-cx0),abs(z-cz0))
        return sstep(0.0,3.5,d)*sstep(0.0,10.0,e)
    def h(x,z):
        m=clear(x,z)
        if m<=0: return -0.06
        y=0.13
        for ph,dr,w,a in wv: y+=a*math.sin((x*math.cos(dr)+z*math.sin(dr))*w*6.283+ph)
        for ccx,ccz,r,dp in grid.get((int(x//cell),int(z//cell)),()):
            q=math.hypot(x-ccx,z-ccz)/r
            if q<1.8:
                y+= -min(0.11,r*0.16)*dp*(1-q*q) if q<1.0 else 0.0
                y+= min(0.07,r*0.05)*dp*math.exp(-((q-1.05)/0.25)**2)
        return max(0.012,y)*m-0.06*(1-m)
    H=[[h(cx0-half+i*step,cz0-half+j*step) for i in range(n)] for j in range(n)]
    P=[];N=[]
    for j in range(n):
        for i in range(n):
            x=cx0-half+i*step; z=cz0-half+j*step
            dx=H[j][min(n-1,i+1)]-H[j][max(0,i-1)]; dz=H[min(n-1,j+1)][i]-H[max(0,j-1)][i]
            nx,ny,nz=-dx,2*step,-dz; l=math.sqrt(nx*nx+ny*ny+nz*nz)
            P.append((x,H[j][i],z)); N.append((nx/l,ny/l,nz/l))
    idx=[]
    for j in range(n-1):
        for i in range(n-1):
            a=j*n+i; b=a+1; c=a+n; d=c+1
            if max(P[a][1],P[b][1],P[c][1],P[d][1])<=-0.05: continue
            idx+=[a,c,d, a,d,b]
    used=sorted(set(idx)); remap={o:k for k,o in enumerate(used)}
    return f'''        def Mesh "GroundRelief" (
            prepend apiSchemas = ["MaterialBindingAPI"]
            doc = "Hummocks and craterlets over the flat site. Seen, not touched."
        )
        {{
            point3f[] points = [{", ".join("(%.2f, %.3f, %.2f)"%P[o] for o in used)}]
            normal3f[] normals = [{", ".join("(%.3f, %.3f, %.3f)"%N[o] for o in used)}] (
                interpolation = "vertex"
            )
            int[] faceVertexIndices = [{", ".join(str(remap[o]) for o in idx)}]
            int[] faceVertexCounts = [{", ".join(["3"]*(len(idx)//3))}]
            uniform token subdivisionScheme = "none"
            color3f[] primvars:displayColor = [(0.3, 0.29, 0.27)]
            rel material:binding = </World/Regolith>
        }}'''
def earth(c=(-3300.0,760.0,-2100.0),r=150.0,nu=64,nv=32):
    """Earth above the far rim: a sphere lit by the scene's own sun, so its phase is right.
    Drawn about twice as large than it would be seen from the Moon."""
    R="/World/Scenery/EarthInSky"; P=[];N=[];ST=[];I=[]
    for j in range(nv+1):
        th=math.pi*j/nv
        for i in range(nu+1):
            ph=2*math.pi*i/nu
            n=(math.sin(th)*math.cos(ph),math.cos(th),math.sin(th)*math.sin(ph))
            P.append(tuple(c[k]+r*n[k] for k in range(3))); N.append(n); ST.append((1-i/nu,1-j/nv))
    for j in range(nv):
        for i in range(nu):
            a=j*(nu+1)+i; I+= [a,a+1,a+nu+2,a+nu+1]
    return f'''        def Xform "EarthInSky"
        {{
            def Material "EarthLook"
            {{
                token outputs:surface.connect = <{R}/EarthLook/Surface.outputs:surface>
                def Shader "Surface"
                {{
                    uniform token info:id = "UsdPreviewSurface"
                    color3f inputs:diffuseColor.connect = <{R}/EarthLook/Map.outputs:rgb>
                    float inputs:roughness = 0.9
                    float inputs:metallic = 0.0
                    token outputs:surface
                }}
                def Shader "Map"
                {{
                    uniform token info:id = "UsdUVTexture"
                    asset inputs:file = @lunco://textures/earth_blue_marble_2k.jpg@
                    float2 inputs:st.connect = <{R}/EarthLook/St.outputs:result>
                    float3 outputs:rgb
                }}
                def Shader "St"
                {{
                    uniform token info:id = "UsdPrimvarReader_float2"
                    string inputs:varname = "st"
                    float2 outputs:result
                }}
            }}
            def Mesh "Globe" (
                prepend apiSchemas = ["MaterialBindingAPI"]
            )
            {{
                point3f[] points = [{", ".join("(%.1f, %.1f, %.1f)"%q for q in P)}]
                normal3f[] normals = [{", ".join("(%.3f, %.3f, %.3f)"%q for q in N)}] (
                    interpolation = "vertex"
                )
                texCoord2f[] primvars:st = [{", ".join("(%.4f, %.4f)"%q for q in ST)}] (
                    interpolation = "vertex"
                )
                int[] faceVertexIndices = [{", ".join(map(str,I))}]
                int[] faceVertexCounts = [{", ".join(["4"]*(len(I)//4))}]
                uniform token subdivisionScheme = "none"
                uniform bool doubleSided = true
                rel material:binding = <{R}/EarthLook>
            }}
        }}'''
def scenery():
    t,nv=terrain(); r,nr=rocks()
    return f'''    def Scope "Scenery" (
        doc = "Seen, not touched: nothing here collides or takes part in the mission."
    )
    {{
{t}
{ground()}
        def Scope "Rocks"
        {{
{r}
        }}
{structures()}
{hardware()}
{detail()}
{plant()}
{dish()}
{earth()}
    }}''', nv, nr

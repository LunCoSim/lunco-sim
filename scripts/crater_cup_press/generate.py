import re, math, random, colorsys, sys
SRC, OUT = sys.argv[1], sys.argv[2]
lines = open(SRC).read().split('\n')
GPRIM = {'Cube','Cylinder','Sphere','Cone','Capsule','Mesh'}
stack=[]  # (name,type,indent)
prims={}  # path -> dict
order=[]
pending=None
cur=None
for ln in lines:
    m=re.match(r'^(\s*)(def|over)\s+(?:(\w+)\s+)?"([^"]+)"', ln)
    if m:
        pending=(m.group(4), m.group(3) or '', len(m.group(1)))
        continue
    s=ln.strip()
    if s=='{' and pending:
        stack.append(pending); pending=None
        path='/'+'/'.join(n for n,_,_ in stack)
        prims[path]={'type':stack[-1][1],'color':None,'bound':False,'pos':None}
        order.append(path); continue
    if s=='}' and stack:
        stack.pop(); continue
    if not stack: continue
    path='/'+'/'.join(n for n,_,_ in stack)
    p=prims[path]
    m=re.search(r'primvars:displayColor = \[\(([^)]*)\)\]', ln)
    if m: p['color']=tuple(float(x) for x in m.group(1).split(','))
    if re.search(r'rel material:binding = <', ln): p['bound']=True
    m=re.search(r'xformOp:translate = \(([^)]*)\)', ln)
    if m: p['pos']=tuple(float(x) for x in m.group(1).split(','))

SKIP_ROOTS=('/World/Ground','/World/CraterRim')
targets=[(pa,p) for pa,p in prims.items() if p['type'] in GPRIM and p['color'] and not p['bound'] and not pa.startswith(SKIP_ROOTS)]

def finish(c):
    """Flight-hardware palette: white thermal paint, bare and anodised metal, kapton gold."""
    r,g_,b=c; h,s,v=colorsys.rgb_to_hsv(r,g_,b)
    if s<0.18:
        if v>0.62: return (min(v,0.8),)*3, 0.55, 0.04
        if v>0.28: return (v*1.05,v*1.07,v*1.1), 0.34, 0.82
        if v>0.09: return (v,v,v*1.04), 0.46, 0.6
        return (v,v,v), 0.8, 0.1
    if 0.06<h<0.19: return (0.74,0.52,0.2), 0.3, 0.88        # yellow, orange: kapton gold
    if 0.4<h<0.62: return (0.76,0.77,0.78), 0.5, 0.05        # teal, cyan: white paint
    return colorsys.hsv_to_rgb(h,s*0.3,min(v,0.6)), 0.45, 0.5
mats={}
def matname(c):
    k=tuple(round(x,3) for x in c)
    if k not in mats: mats[k]='Finish%02d'%len(mats)
    return mats[k]

# nested overs
tree={}
for pa,p in targets:
    node=tree
    for part in pa.strip('/').split('/')[1:]:
        node=node.setdefault(part,{})
    node['__mat__']=matname(p['color'])
def emit(node,ind):
    out=[]
    for k,v in node.items():
        if k in ('__mat__','__hide__','__extra__'): continue
        pad=' '*ind
        if '__hide__' in v:
            out.append(f'{pad}over "{k}"\n{pad}{{\n{pad}    token visibility = "invisible"\n{pad}}}')
            continue
        if '__mat__' in v:
            out.append(f'{pad}over "{k}" (\n{pad}    prepend apiSchemas = ["MaterialBindingAPI"]\n{pad})\n{pad}{{')
            out.append(f'{pad}    rel material:binding = </World/{('RangeFinishes/Foil' if v['__mat__'].startswith('..') else 'PressFinishes/'+v['__mat__'])}>')
        else:
            out.append(f'{pad}over "{k}"\n{pad}{{')
        out+=emit(v,ind+4)
        if '__extra__' in v: out.append(v['__extra__'])
        out.append(f'{pad}}}')
    return out
HIDE=['Court','Sample1','Sample2','Sample3','Comet']
FOIL=['ProductTank0/Insulation','ProductTank0/Cap0','ProductTank0/Cap2','ProductTank1/Insulation','ProductTank1/Cap0','ProductTank1/Cap2','PolarWorks/ColdTrap']
for pa in FOIL:
    node=tree
    for part in pa.split('/'): node=node.setdefault(part,{})
    node['__mat__']='../RangeFinishes/Foil'
for h in HIDE: tree.pop(h,None)
for n in ['Retort','RetortFlange0','RetortFlange1','RetortFlange2','RetortFlange3','RetortFlange4','RetortDome','FeedScrew','ResidueScrew']:
    tree.setdefault('PolarWorks',{})[n]={'__hide__':True}
import scenery
_L=tree.setdefault('HopperLander',{})
for n in ['Bus','EquipmentBay','InstrumentDeck','Avionics','Nozzle','AntennaBoom','HighGain']+[f'{a}{k}' for a in ('Shock','BraceX','BraceZ','Foot','PressureVessel','TankBand') for k in range(4)]:
    _L[n]={'__hide__':True}
_L['__extra__']=scenery.lander()
tree.setdefault('FieldStation',{})['__extra__']=scenery.HABLOOK.replace('            ','        ',0)
overs=emit(tree,4)

matdefs=[]
def hull(name,root,col,panel=1.1,wear=0.14,dust=0.4,accent=(0.86,0.36,0.06)):
    """Painted panels with seams, fasteners, chipped edges and dust settling at the foot."""
    return f'''        def Material "{name}"
        {{
            token outputs:surface
            token outputs:surface.connect = <{root}/{name}/Shader.outputs:surface>
            def Shader "Shader"
            {{
                uniform token info:implementationSource = "sourceAsset"
                uniform asset info:wesl:sourceAsset = @lunco://shaders/rover_hull.wesl@
                color3f inputs:display_color = ({col[0]:.3f}, {col[1]:.3f}, {col[2]:.3f})
                color3f inputs:accent_color = ({accent[0]}, {accent[1]}, {accent[2]})
                color3f inputs:dust_color = (0.36, 0.35, 0.33)
                float inputs:panel_scale = {panel}
                float inputs:panel_line = 0.018
                float inputs:rivet_density = 0.6
                float inputs:wear = {wear}
                float inputs:dust_height = 0.3
                float inputs:dust_amount = {dust}
                token outputs:surface
            }}
        }}'''
matdefs.append(hull('HullWhite','/World/PressFinishes',(0.8,0.8,0.78),panel=0.7,wear=0.1,dust=0.45))
for k,name in mats.items():
    col,rough,metal=finish(k)
    if metal<0.1 and col[0]>0.6:
        matdefs.append(hull(name,'/World/PressFinishes',col)); continue
    matdefs.append(f'''        def Material "{name}"
        {{
            token outputs:surface
            token outputs:surface.connect = </World/PressFinishes/{name}/Surface.outputs:surface>
            def Shader "Surface"
            {{
                uniform token info:id = "UsdPreviewSurface"
                custom color3f inputs:diffuseColor = ({col[0]:.3f}, {col[1]:.3f}, {col[2]:.3f})
                custom float inputs:roughness = {rough}
                custom float inputs:metallic = {metal}
                custom token outputs:surface = ""
            }}
        }}''')

sys.path.insert(0, __import__('os').path.dirname(__file__))
import scenery
ridge,nv,nr=scenery.scenery()
print('relief verts',nv,'rocks',nr)
rocks=[]
doc=f'''#usda 1.0
(
    defaultPrim = "World"
    doc = "Crater Cup, presentation layer. Composes the playable scene unchanged and adds what a photograph needs: polar sunlight, light scattered from the regolith, surface finishes for parts that only had a display colour, rising ground with craters and a far rim, loose rocks, outlying structures, lighting masts, radiators and a blast berm; the game track and its props are hidden. Scenery has no collision, so the mission behaves as in crater_cup.usda."
    upAxis = "Y"
    metersPerUnit = 1.0
)

def Xform "World" (
    prepend references = @lunco://scenes/luncosim/crater_cup.usda@</World>
)
{{
    over "Sun"
    {{
        double3 xformOp:rotateXYZ = (-14.0, -40.0, 0.0)
    }}
    def LunCoEnvironment "PressEnvironment"
    {{
        float lunco:env:bloomIntensity = 0.22
    }}
    def DomeLight "RegolithBounce" (
        doc = "Sunlight scattered from the surrounding regolith onto shaded faces."
    )
    {{
        float inputs:intensity = 380.0
        color3f inputs:color = (1.0, 0.97, 0.93)
    }}
    def Scope "PressFinishes"
    {{
{chr(10).join(matdefs)}
    }}
{ridge}
{chr(10).join(overs)}
    over "NightSky"
    {{
        over "Looks"
        {{
            over "Starfield"
            {{
                over "Shader"
                {{
                    float inputs:band_intensity = 0.0
                    float inputs:brightness = 0.05
                }}
            }}
        }}
    }}
    over "Court" {{ token visibility = "invisible" }}
    over "Sample1" {{ token visibility = "invisible" }}
    over "Sample2" {{ token visibility = "invisible" }}
    over "Sample3" {{ token visibility = "invisible" }}
    over "Comet" {{ token visibility = "invisible" }}
}}
'''
open(OUT,'w').write(doc)
print('targets',len(targets),'materials',len(mats),'rocks',len(rocks),'lines',doc.count(chr(10)))

# Renders the hover popup's 3D weather icons, one consistent set, in one Blender run.
# Run: blender.exe -b --factory-startup -P assets/blender/weather_icons.py
# Then: python assets/blender/make_weather_icons.py (puts them on the popup backgrounds).
# Layers go to target/blender/weather/ (ignored by git).
import math, os
import bpy, bmesh

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "..", "target", "blender", "weather")
NAMES = ["sun", "moon", "partly", "cloudy", "rain", "heavy-rain", "thunder", "snow", "fog", "wind"]


def lin(hex_):
    c = [int(hex_[i:i + 2], 16) / 255 for i in (1, 3, 5)]
    return (*[x / 12.92 if x <= 0.04045 else ((x + 0.055) / 1.055) ** 2.4 for x in c], 1.0)


MATS = {}


def mat(hex_, rough=0.45, emit=0.0):
    if hex_ in MATS:
        return MATS[hex_]
    m = bpy.data.materials.new(hex_)
    m.use_nodes = True
    p = m.node_tree.nodes["Principled BSDF"]
    p.inputs["Base Color"].default_value = lin(hex_)
    p.inputs["Roughness"].default_value = rough
    p.inputs["Specular IOR Level"].default_value = 0.2
    if emit:
        p.inputs["Emission Color"].default_value = lin(hex_)
        p.inputs["Emission Strength"].default_value = emit
    MATS[hex_] = m
    return m


SUN, MOON, CLOUD, CLOUD_BACK, DARK, DARK_BACK = "#FFB627", "#F6E4A6", "#F4F7FB", "#C9D2DE", "#8C97A8", "#6C778A"
DROP, BOLT, SNOW, FOG, WIND = "#4AA8FF", "#FFC21A", "#A6D2FA", "#B9C3D1", "#8EC5F5"

bpy.ops.wm.read_factory_settings(use_empty=True)
scene = bpy.context.scene
current = None  # collection that new objects go into


def put(ob, material):
    for c in list(ob.users_collection):
        c.objects.unlink(ob)
    current.objects.link(ob)
    ob.data.materials.clear()
    ob.data.materials.append(material)
    if ob.type == "MESH":
        for p in ob.data.polygons:
            p.use_smooth = True
    return ob


def sphere(x, z, r, material, y=0.0, scale=(1, 1, 1), rot=(0, 0, 0)):
    bpy.ops.mesh.primitive_uv_sphere_add(radius=r, location=(x, y, z), segments=48, ring_count=24)
    ob = bpy.context.active_object
    ob.scale, ob.rotation_euler = scale, rot
    return put(ob, material)


def capsule(x0, z0, x1, z1, r, material, y=0.0):
    """A rounded bar from (x0, z0) to (x1, z1) in the picture plane."""
    length = math.hypot(x1 - x0, z1 - z0)
    angle = math.atan2(z1 - z0, x1 - x0)
    ob = sphere((x0 + x1) / 2, (z0 + z1) / 2, 1.0, material, y, (length / 2 + r, r, r), (0, -angle, 0))
    return ob


def cloud(cx, cz, s, front, back=None, y=0.0):
    parts = [(-0.46, -0.06, 0.34), (0.02, 0.14, 0.46), (0.48, -0.04, 0.33)]
    for dx, dz, r in parts:
        sphere(cx + dx * s, cz + dz * s, r * s, mat(front), y)
    capsule(cx - 0.5 * s, cz - 0.2 * s, cx + 0.52 * s, cz - 0.2 * s, 0.24 * s, mat(front), y)
    if back:  # a second, darker cloud peeking out behind
        for dx, dz, r in [(0.55, 0.42, 0.3), (0.9, 0.3, 0.24)]:
            sphere(cx + dx * s, cz + dz * s, r * s, mat(back), y + 0.6)


def sun(cx, cz, r, y=0.0):
    sphere(cx, cz, r, mat(SUN, 0.35, 0.25), y)
    for k in range(8):
        a = k * math.pi / 4
        capsule(cx + math.cos(a) * r * 1.35, cz + math.sin(a) * r * 1.35,
                cx + math.cos(a) * r * 1.7, cz + math.sin(a) * r * 1.7, r * 0.11, mat(SUN, 0.35, 0.25), y)


def drops(xs, z, length, tilt=0.25):
    for i, x in enumerate(xs):
        dz = z - (i % 2) * 0.12
        sphere(x, dz, 1.0, mat(DROP, 0.25), 0.0, (0.075, 0.075, length), (0, tilt, 0))


def flake(cx, cz, r):
    for k in range(3):
        a = k * math.pi / 3
        capsule(cx - math.cos(a) * r, cz - math.sin(a) * r, cx + math.cos(a) * r, cz + math.sin(a) * r, 0.045, mat(SNOW, 0.5))
    sphere(cx, cz, 0.06, mat(SNOW, 0.5))


def solid(name, outline, depth, material, bevel):
    bm = bmesh.new()
    bm.faces.new([bm.verts.new((x, 0.0, z)) for x, z in outline])
    bmesh.ops.recalc_face_normals(bm, faces=bm.faces)
    me = bpy.data.meshes.new(name)
    bm.to_mesh(me)
    bm.free()
    ob = bpy.data.objects.new(name, me)
    current.objects.link(ob)
    ob.data.materials.append(material)
    so = ob.modifiers.new("solid", "SOLIDIFY")
    so.thickness, so.offset = depth, 0
    bev = ob.modifiers.new("bevel", "BEVEL")
    bev.width, bev.segments, bev.limit_method = bevel, 3, "ANGLE"
    return ob


def swoosh(x0, x1, z, curl, material):
    """A wind line with a curl at its right end, as a curve with a round bevel."""
    pts = [(x0 + (x1 - x0) * i / 8, z) for i in range(9)]
    pts += [(x1 + curl * math.sin(a), z + curl - curl * math.cos(a))
            for a in (math.pi * i / 10 for i in range(1, 16))]
    cu = bpy.data.curves.new("wind", "CURVE")
    cu.dimensions, cu.bevel_depth, cu.bevel_resolution = "3D", 0.055, 6
    cu.use_fill_caps = True
    sp = cu.splines.new("POLY")
    sp.points.add(len(pts) - 1)
    for p, (x, zz) in zip(sp.points, pts):
        p.co = (x, 0.0, zz, 1.0)
    ob = bpy.data.objects.new("wind", cu)
    current.objects.link(ob)
    ob.data.materials.append(material)
    return ob


def build(name):
    if name == "sun":
        sun(0, 0, 0.48)
    elif name == "moon":
        moon = sphere(0, 0, 0.66, mat(MOON, 0.5))
        # A cylinder along the view axis cuts a clean crescent outline.
        bpy.ops.mesh.primitive_cylinder_add(radius=0.56, depth=4, location=(0.34, 0, 0.24),
                                            rotation=(math.radians(90), 0, 0), vertices=96)
        cut = put(bpy.context.active_object, mat(MOON))
        cut.hide_render = True
        bo = moon.modifiers.new("cut", "BOOLEAN")
        bo.operation, bo.object = "DIFFERENCE", cut
        moon.modifiers.new("bevel", "BEVEL").width = 0.03
    elif name == "partly":
        sun(0.3, 0.32, 0.36, 0.8)
        cloud(-0.12, -0.2, 0.9, CLOUD)
    elif name == "cloudy":
        cloud(-0.12, -0.12, 0.95, CLOUD, CLOUD_BACK)
    elif name == "rain":
        cloud(0, 0.28, 0.9, CLOUD)
        drops([-0.4, 0.0, 0.4], -0.55, 0.16)
    elif name == "heavy-rain":
        cloud(0, 0.3, 0.92, DARK, DARK_BACK)
        drops([-0.55, -0.27, 0.01, 0.29, 0.57], -0.55, 0.2)
    elif name == "thunder":
        cloud(0, 0.3, 0.92, DARK, DARK_BACK)
        bolt = [(0.06, -0.08), (-0.22, -0.52), (-0.02, -0.52), (-0.14, -0.92), (0.26, -0.38), (0.04, -0.38), (0.2, -0.08)]
        solid("bolt", bolt, 0.14, mat(BOLT, 0.3, 0.3), 0.03).location.y = -0.2
    elif name == "snow":
        cloud(0, 0.28, 0.9, CLOUD)
        for x, z in [(-0.42, -0.55), (0.02, -0.68), (0.44, -0.55)]:
            flake(x, z, 0.16)
    elif name == "fog":
        cloud(0, 0.3, 0.85, CLOUD_BACK)
        for z, x0, x1 in [(-0.28, -0.62, 0.5), (-0.52, -0.45, 0.66), (-0.76, -0.66, 0.36)]:
            capsule(x0, z, x1, z, 0.075, mat(FOG, 0.5), -0.5)
    elif name == "wind":
        swoosh(-0.8, 0.3, 0.32, 0.2, mat(WIND, 0.35))
        swoosh(-0.6, 0.55, -0.02, 0.22, mat(WIND, 0.35))
        swoosh(-0.85, 0.05, -0.38, 0.17, mat(WIND, 0.35))


groups = {}
for n in NAMES:
    current = bpy.data.collections.new(n)
    scene.collection.children.link(current)
    groups[n] = current
    build(n)

# Front view: an orthographic camera looking along +Y at the picture plane.
cam_data = bpy.data.cameras.new("cam")
cam_data.type, cam_data.ortho_scale = "ORTHO", 2.3
cam = bpy.data.objects.new("cam", cam_data)
cam.location, cam.rotation_euler = (0, -10, 0), (math.radians(90), 0, 0)
scene.collection.objects.link(cam)
scene.camera = cam

sun_light = bpy.data.lights.new("key", "SUN")
sun_light.energy, sun_light.angle = 2.2, math.radians(15)
key = bpy.data.objects.new("key", sun_light)
key.rotation_euler = (math.radians(55), math.radians(-35), 0)  # from the upper left, in front
scene.collection.objects.link(key)
world = bpy.data.worlds.new("world")
world.use_nodes = True
world.node_tree.nodes["Background"].inputs["Color"].default_value = (1, 1, 1, 1)
world.node_tree.nodes["Background"].inputs["Strength"].default_value = 0.6
scene.world = world

engines = bpy.types.RenderSettings.bl_rna.properties["engine"].enum_items.keys()
scene.render.engine = next(e for e in engines if "EEVEE" in e)
r = scene.render
r.resolution_x = r.resolution_y = 256
r.film_transparent = True
r.image_settings.file_format = "PNG"
r.image_settings.color_mode = "RGBA"
scene.view_settings.view_transform = "Standard"

for n in NAMES:
    for m, c in groups.items():
        c.hide_render = m != n
    r.filepath = os.path.abspath(os.path.join(OUT, n + ".png"))
    bpy.ops.render.render(write_still=True)
    print("RENDERED", r.filepath)

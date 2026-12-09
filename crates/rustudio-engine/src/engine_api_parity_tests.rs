// RE-014 regression tests. Included inside runtime::tests so they run real
// server Scripts in the production VM and deterministic fixed-dt scheduler.
fn parity_assertions(d: Document, code: &str, allow_error: Option<&str>) {
    let source = format!("--!native\ntask.wait()\n{code}\nprint('RE014_ASSERTIONS_COMPLETE')");
    let out = run_in_place(d, &source);
    assert!(out.iter().any(|(_, s)| s.starts_with("RE014_ASSERTIONS_COMPLETE")), "script did not complete: {out:?}");
    if let Some(marker) = allow_error {
        assert!(out.iter().any(|(level, s)| *level == Level::Error && s.contains(marker)), "expected callback error not observed: {out:?}");
    }
    assert!(out.iter().all(|(level, s)| *level != Level::Error || allow_error.is_some_and(|marker| s.contains(marker))), "{out:?}");
}

#[test]
fn engine_api_parity_reserved_attributes() {
    let mut d = Document::new_place();
    let ws = d.workspace().unwrap();
    let mut attrs = Attributes::new();
    attrs.insert("RBXexisting".to_string(), Variant::Float64(7.0));
    d.dom.insert(ws, InstanceBuilder::new("Part").with_name("RE014Target")
        .with_property("Attributes", Variant::Attributes(attrs)));
    parity_assertions(d, r#"
        local p = workspace.RE014Target
        assert(p:GetAttribute('RBXexisting') == 7)
        for _, name in {'RBX', 'RBXthing', 'RBXexisting'} do
            local before = p:GetAttribute(name)
            for _, value in {1, {}} do
                local ok, msg = pcall(function() p:SetAttribute(name, value) end)
                assert(not ok and tostring(msg):find('Attempt to assign attribute '..name..'. CoreScript permission required.', 1, true), tostring(msg))
                assert(p:GetAttribute(name) == before)
            end
            assert(not pcall(function() p:SetAttribute(name, nil) end))
            assert(p:GetAttribute(name) == before)
        end
        for _, name in {'rbxTest','RbxTest','XRBXTest','RB','a_b','a-b','a.b','a/b'} do
            p:SetAttribute(name, 4)
            assert(p:GetAttribute(name) == 4)
            p:SetAttribute(name, nil)
            assert(p:GetAttribute(name) == nil)
        end
    "#, None);
}

#[test]
fn engine_api_parity_bindable_fire() {
    parity_assertions(Document::new_place(), r#"
        local b = Instance.new('BindableEvent')
        local touched, finished = 0, false
        local meta = {__index = function() touched += 1; return 1 end,
                      __iter = function() touched += 1; error('unexpected iterator') end}
        local t = setmetatable({setmetatable({n=1}, meta)}, meta)
        local count = 0
        local c = b.Event:Connect(function(x, ...)
            assert(x ~= t and x[1] ~= t[1])
            assert(getmetatable(x) == nil and getmetatable(x[1]) == nil and x.k == nil)
            assert(select('#', ...) == 3)
            local a, n, z = ...
            assert(a == 2 and n == nil and z == nil)
            x[1].n = 9
            count += 1
            task.wait()
            finished = true
        end)
        b:Fire(t, 2, nil, nil)
        assert(not finished and t[1].n == 1)
        for i=1,4 do task.wait() end
        assert(count == 1 and finished and touched == 0 and t[1].n == 1)
        c:Disconnect(); b:Destroy()
    "#, None);
}

#[test]
fn engine_api_parity_bindable_invoke() {
    parity_assertions(Document::new_place(), r#"
        local f = Instance.new('BindableFunction')
        local p = Instance.new('Part')
        local nested = setmetatable({n=1}, {__index={hidden=1}})
        local t = setmetatable({nested=nested, p=p}, {__index={hidden=1}})
        local seen
        f.OnInvoke = function(v, ...)
            assert(v ~= t and v.nested ~= nested and v.p == p)
            assert(getmetatable(v) == nil and getmetatable(v.nested) == nil)
            assert(select('#', ...) == 2)
            v.nested.n = 2; seen = v
            task.wait()
            return v, nil, 3, nil
        end
        local result = table.pack(f:Invoke(t, nil, nil))
        assert(result.n == 4 and result[2] == nil and result[3] == 3 and result[4] == nil)
        local out = result[1]
        assert(out ~= seen and out.nested ~= seen.nested and out.p == p)
        assert(out.nested.n == 2 and t.nested.n == 1 and getmetatable(out) == nil)
        out.nested.n = 99; assert(seen.nested.n == 2)
        f.OnInvoke = function() error('RE014_CALLBACK_FAILURE', 0) end
        local ok, msg = pcall(function() f:Invoke() end)
        assert(not ok and tostring(msg):find('RE014_CALLBACK_FAILURE', 1, true))
        f.OnInvoke = function(v) return v end
        assert(f:Invoke(42) == 42)
        f:Destroy(); p:Destroy()
    "#, None);
}

#[test]
fn engine_api_parity_bindable_limits() {
    parity_assertions(Document::new_place(), r#"
        local f = Instance.new('BindableFunction')
        local e = Instance.new('BindableEvent')
        local calls = 0
        f.OnInvoke = function(v) calls += 1; return v end
        local cycle = {}; cycle.self = cycle
        assert(not pcall(function() f:Invoke(cycle) end) and calls == 0)
        assert(not pcall(function() e:Fire(cycle) end))
        local deep = {}; local node = deep
        for i=1,80 do node.child = {}; node = node.child end
        assert(not pcall(function() f:Invoke(deep) end) and calls == 0)
        assert(not pcall(function() f:Invoke(table.create(60000, 1)) end) and calls == 0)
        local shared = {x=1}
        local dag = f:Invoke({a=shared,b=shared,[3]='sparse'})
        assert(dag.a == dag.b and dag.a ~= shared and dag[3] == 'sparse')
        f.OnInvoke = function() return cycle end
        assert(not pcall(function() f:Invoke() end))
        f.OnInvoke = function(v) return v end
        assert(f:Invoke(4) == 4)
        local bytes = buffer.fromstring('abc')
        local new = f:Invoke(bytes)
        buffer.writeu8(new, 0, 90)
        assert(buffer.tostring(bytes) == 'abc' and buffer.tostring(new) == 'Zbc')
        local pending = Instance.new('BindableFunction')
        local completed = false
        local th = task.spawn(function() pending:Invoke({x=1}); completed = true end)
        task.wait(); task.cancel(th)
        pending.OnInvoke = function(v) return v end
        task.wait(); task.wait(); assert(not completed)
        assert(pending:Invoke(5) == 5)
        pending:Destroy(); f:Destroy(); e:Destroy()
    "#, None);
}

#[test]
fn engine_api_parity_bindable_fanout() {
    parity_assertions(Document::new_place(), r#"
        local e = Instance.new('BindableEvent')
        local t = {n=1}; local delivered = 0
        local c1 = e.Event:Connect(function(v) assert(v ~= t); error('RE014_EXPECTED_HANDLER_ERROR', 0) end)
        local c2 = e.Event:Connect(function(v) assert(v ~= t); delivered += 1 end)
        e:Fire(t)
        for i=1,4 do task.wait() end
        assert(delivered == 1 and t.n == 1)
        c1:Disconnect(); c2:Disconnect(); e:Destroy()
    "#, Some("RE014_EXPECTED_HANDLER_ERROR"));
}

#[test]
fn engine_api_parity_name_signals() {
    for behavior in [1, 2] {
        let mut d = Document::new_place();
        let ws = d.workspace().unwrap();
        d.dom.get_by_ref_mut(ws).unwrap().properties.insert(ustr("SignalBehavior2"), Variant::Enum(Enum::from_u32(behavior)));
        parity_assertions(d, r#"
            local p = Instance.new('Part'); p.Name = 'same'
            local a,b = 0,0
            local c1 = p.Changed:Connect(function(k) assert(k == 'Name'); a += 1 end)
            local c2 = p:GetPropertyChangedSignal('Name'):Connect(function(...) assert(select('#', ...) == 0); b += 1 end)
            task.wait()
            p.Name = 'same'; task.wait(); assert(a == 0 and b == 0)
            p.Name = 'changed'; task.wait(); assert(a == 1 and b == 1 and p.Name == 'changed')
            p.Name = 'changed'; task.wait(); assert(a == 1 and b == 1)
            c1:Disconnect(); c2:Disconnect(); p:Destroy()
        "#, None);
    }
}

#[test]
fn engine_api_parity_name_journal() {
    let rt = Runtime::new().unwrap();
    rt.enter(World::new(Document::new_place(), RunMode::Run));
    rt.bind_globals().unwrap();
    let exec = |src| rt.lua.load(src).exec().unwrap();
    exec("p = Instance.new('Part', workspace); p.Name = 'same'");
    let end = || world(&rt.lua).unwrap().d().journal_end();
    let before = end();
    exec("p.Name = 'same'"); rt.dispatch(); assert_eq!(end(), before);
    exec("p.Name = 'different'"); rt.dispatch(); assert_eq!(end(), before + 1);
    exec("p.Name = 'different'"); rt.dispatch(); assert_eq!(end(), before + 1);
}

#[test]
fn engine_api_parity_datatypes_properties() {
    parity_assertions(Document::new_place(), r#"
        local z = Vector3.zero.Unit
        assert(z.X ~= z.X and z.Y ~= z.Y and z.Z ~= z.Z)
        assert((Vector3.new(3,4,0).Unit - Vector3.new(.6,.8,0)).Magnitude < 1e-6)
        for _, class in {'Part','MeshPart','WedgePart','TrussPart'} do
            local p = Instance.new(class)
            local function check(x, y, z)
                assert((p.Size - Vector3.new(x,y,z)).Magnitude < 1e-6, class..': '..tostring(p.Size))
            end
            p.Size = Vector3.zero; check(.001,.001,.001)
            p.Size = Vector3.new(-1,2049,2); check(.001,2048,2)
            p.Size = Vector3.new(2,3,4); check(2,3,4)
            assert(not pcall(function() p.Size = Vector3.new(0/0,2,3) end)); check(2,3,4)
            p:Destroy()
        end
        local iv = Instance.new('IntValue')
        for _, case in {{3.7,4},{-3.7,-4},{.5,1},{-.5,-1},{1.5,2},{-1.5,-2},{4,4},{2^53,2^53},{-2^63,-2^63}} do
            iv.Value = case[1]; assert(iv.Value == case[2], tostring(iv.Value))
        end
        local p = Instance.new('Part')
        p.Transparency = .4; p.Transparency = {}; assert(p.Transparency == 0)
        p.Transparency = 2; assert(p.Transparency == 1)
        p.Transparency = -1; assert(p.Transparency == 0)
        local n = Instance.new('NumberValue'); n.Value = .4
        assert(not pcall(function() n.Value = {} end)); assert(n.Value == .4)
        p.CFrame = CFrame.Angles(0, math.rad(90), 0)
        assert((p.Orientation - Vector3.new(0,90,0)).Magnitude < 1e-3, tostring(p.Orientation))
        print('RE014_ORIENTATION', tostring(p.Orientation), 1/p.Orientation.X, 1/p.Orientation.Z)
        p:Destroy(); n:Destroy(); iv:Destroy()
    "#, None);
}

#[test]
fn engine_api_parity_errors() {
    parity_assertions(Document::new_place(), r#"
        local p = Instance.new('Part'); local before = p.Material
        local function expect(f, expected)
            local ok, msg = pcall(f)
            assert(not ok, 'expected error: '..expected)
            local text = tostring(msg):gsub('^ServerScriptService%.T:%d+: ', '')
            assert(text == expected, text..' != '..expected)
        end
        expect(function() Instance.new() end, "missing argument #1 to 'new' (string expected)")
        expect(Instance.new, "missing argument #1 to 'new' (string expected)")
        local okNil, errNil = pcall(Instance.new, nil)
        assert(not okNil and tostring(errNil):find('error converting Lua nil to String', 1, true), tostring(errNil))
        local okRestricted, errRestricted = pcall(Instance.new, 'RealtimeMedia')
        assert(not okRestricted and tostring(errRestricted):find('lacking capability InternalTest', 1, true), tostring(errRestricted))
        local child = Instance.new('Folder', p)
        assert(child.Parent == p)
        child:Destroy()
        expect(function() p.Parent = p end, 'Attempt to set Part as its own parent')
        assert(p.Parent == nil)
        expect(function() p.Material = 'NotAMaterial' end, 'Unable to assign property Material. Invalid value "NotAMaterial" for enum Material')
        assert(p.Material == before)
        expect(function() p:SetAttribute('t', {}) end, 'Array is not a supported attribute type')
        assert(p:GetAttribute('t') == nil)
        expect(function() p:SetAttribute('a b',1) end, [[Attribute name contains illegal character ' ' ("a b")]])
        expect(function() NumberRange.new(2,1) end, 'NumberRange: invalid range')
        assert(NumberRange.new(1+1e-10,1).Min == 1)
        assert(NumberRange.new(2).Max == 2 and NumberRange.new(1,2).Max == 2)
        p.Material = Enum.Material.Plastic; assert(p.Material == Enum.Material.Plastic)
        p:Destroy()
    "#, None);
}

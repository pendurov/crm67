"""Run only against the disposable cluster created by test-crm67-pg.sh."""
import base64
import csv
import io
import hashlib
import hmac
import http.server
import threading
import http.client
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time
from urllib.parse import urlencode, parse_qs, urlsplit

with socket.socket() as sock:
    sock.bind(("127.0.0.1", 0))
    port = sock.getsockname()[1]

cookie = ""


def call(path, body=None, method=None, status=None, **headers):
    global cookie
    if status is None:
        create = body is not None and method in (None, "POST") and (path in {
            "deals","tasks","contacts","companies","pipelines","stages","custom-fields",
            "pipeline-groups","roles","users","user-groups","inbox","entities/bulk-task","deals/quick"}
            or path == "invites" or path.startswith(("invite/", "entity-notes/"))
            or (path.startswith("tasks/") and path.endswith("/checklist"))
            or (path.startswith("deals/") and path.endswith(("/notes", "/communications"))))
        status = 201 if create else 200
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    conn.request(method or ("GET" if body is None else "POST"), "/api/" + path,
                 None if body is None else json.dumps(body),
                 {"Content-Type": "application/json", "Cookie": cookie, **headers})
    res = conn.getresponse()
    content = res.read()
    assert res.status == status, (path, res.status, content[:200])
    if res.getheader("Set-Cookie"):
        cookie = res.getheader("Set-Cookie").split(";")[0]
    conn.close()
    if status==200 and path.startswith("export/"):
        assert res.getheader("Content-Type").startswith("text/csv")
        return list(csv.DictReader(io.StringIO(content.decode("utf-8-sig"))))
    return json.loads(content) if status!=204 else None


def source_csv(body=None,status=201):
    if body is None:
        body=("ID;Название сделки;Этап;Воронка;Бюджет;Контакт;Компания;Примечание;Ответственный\n"
              "697801;CsvOne;Первый;Из файла;2100;Ольга;Тест ООО;Звонок;Мария\n"
              "697802;CsvTwo;Успешно;Из файла;500;Ольга;Тест ООО;Письмо;Мария\n"
              "697802;CsvDuplicate;Первый;Из файла;100;;;;\n"
              "697803;CsvExcluded;Первый;Не брать;100;;;;\n").encode()
    c=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
    c.request("POST","/api/migration/csv",body,{"Content-Type":"text/csv","Cookie":cookie,"X-File-Name":"Export%2067.csv"})
    res=c.getresponse()
    content=res.read()
    c.close()
    assert res.status==status,(res.status,content[:260])
    return json.loads(content)

def csv_preview():
    source_csv(b"unknown\n1",400)
    job=source_csv()
    assert job["source"]=="amo_csv" and job["accountName"]=="Export 67.csv",job
    assert job["overview"]["deals"]==3 and job["overview"]["skipped"]["duplicateId"]==1,job
    source_csv(status=409)
    call("migration/cancel",{})
    assert call("migration")["status"]=="cancelled"
    call("migration/token",dict(jobId=1,token="bad"),status=409)
    source_csv()
    call("migration/start",{},status=409)
    call("migration/settings",dict(pipelines=[dict(id=123)]),"PUT",400)
    call("migration/settings",dict(pipelines=[dict(id=1)],users={}),"PUT")
    job=call("migration/plan",{})
    assert job["status"]=="planned" and job["plan"]["counts"]["deals"]==2,job
    assert not call("deals?q=CsvOne")

def sql(statement, database=None):
    return subprocess.check_output(["psql","-XAtq","-d",database or sys.argv[2],"-v","ON_ERROR_STOP=1","-c",statement]).decode().strip()

def csv_finish():
    assert call("migration/plan")["counts"]["notes"]==2
    assert call("migration/start",{})["status"]=="done"
    report=call("migration/report")["report"]
    assert report["totals"]["deals"]==2 and report["totals"]["contacts"]==report["totals"]["companies"]==1,report
    first,=call("deals?q=CsvOne")
    second,=call("deals?q=CsvTwo")
    assert first["price"]==2100 and first["contact_id"] and first["contact_id"]==second["contact_id"],first
    assert not call("deals?q=CsvExcluded")
    call("migration/start",{},status=409)
    source_csv()
    call("migration/settings",dict(pipelines=[dict(id=1)]),"PUT")
    assert call("migration/plan",{})["plan"]["counts"]["deals"]==0
    call("migration/start",{})
    assert len(call("deals?q=CsvOne"))==1
    assert call("migration/report")["report"]["totals"]["skipped"]==2

    sample=Path(__file__).resolve().parents[1]/"tests/fixtures/amo-csv/deals.csv"
    for fresh in (True,False):
        source_csv(sample.read_bytes())
        assert call("migration/pipelines/2/count")["count"]==2
        call("migration/settings",dict(pipelines=[dict(id=1),dict(id=2)]),"PUT")
        assert call("migration/plan",{})["plan"]["counts"]["deals"]==(6 if fresh else 0)
        call("migration/start",{})
        report=call("migration/report")["report"]
        assert report["ok"] and report["totals"]["dealsReused"]==(0 if fresh else 6),report
    assert sql("SELECT count(*) FROM crm67_csv_source")=="0"
    assert sql("SELECT count(*) FROM deals WHERE name='Поставка столов'")=="2"
    assert sql("SELECT phone,work_phone,email FROM contacts WHERE name='Иван Вымыслов'")=="+7 (900) 000-00-02|+7 (495) 000-00-01|ivan@example.test"
    assert sql("SELECT count(*) FROM notes n JOIN migration_map m ON m.kind='deal' AND m.crm_id=n.deal_id WHERE m.src_id='1001'")=="2"

    # Existing cards added after preview invalidate the plan. Replanning must link both without overwriting them.
    source_csv(("ID;Название сделки;Этап;Воронка;Полное имя контакта;Рабочий email (контакт);Компания;Web (компания)\n"
                "765431;CsvMerge;Первый;Из файла;Имя в файле;match@csv.example;Фирма;https://match-csv.example\n").encode())
    call("migration/settings",dict(pipelines=[dict(id=1)]),"PUT")
    assert call("migration/plan",{})["plan"]["mergeCount"]==0
    company=call("companies",dict(name="Existing company",website="https://match-csv.example"))["id"]
    person=call("contacts",dict(name="Existing client",email="match@csv.example"))["id"]
    call("migration/start",{},status=409)
    assert not call("deals?q=CsvMerge")
    assert call("migration/plan",{})["plan"]["mergeCount"]==2
    matches=call("migration/plan")["merges"]
    assert {(m["reason"],m["crmId"]) for m in matches}=={("email",person),("site",company)},matches
    assert call("migration/start",{})["status"]=="done"
    linked,=call("deals?q=CsvMerge")
    assert linked["contact_id"]==person and linked["company_id"]==company,linked
    assert call("migration/report")["report"]["totals"]["merged"]==2
    assert sql(f"SELECT name FROM contacts WHERE id={person}")=="Existing client"

def transfer(path, data=None, status=200, name="Test%20file.txt"):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    conn.request("GET" if data is None else "POST", "/api/attachments/" + path, data,
                 {"Content-Type": "application/octet-stream", "Cookie": cookie, "x-file-name": name})
    res = conn.getresponse()
    content = res.read()
    assert res.status == status, (path, res.status, content[:200])
    conn.close()
    return content


deliveries = []
file_expiries=[]
class Receiver(http.server.BaseHTTPRequestHandler):
    def log_request(self,code="-",size="-"):
        # Never include short-lived signed URLs in test output.
        if not self.path.startswith("/hook/files/"):
            super().log_request(code,size)

    def do_GET(self):
        if self.path.startswith("/hook/files/att-1?"):
            q=parse_qs(urlsplit(self.path).query)
            expires=q["expires"][0]
            assert 0<int(expires)-time.time()<=301
            file_expiries.append(int(expires))
            data=f"crm67-file\nproject\natt-1\n{expires}".encode()
            assert q["signature"][0]==hmac.new(ht["secret"].encode(),data,hashlib.sha256).hexdigest()
        else:
            assert self.path in ("/sample","/photo")
        payload=png if self.path=="/photo" else b"sample"
        self.send_response(200)
        self.send_header("Content-Type","audio/mpeg")
        self.send_header("Content-Length",str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path=="/hook/channels":
            env=json.loads(data)
            assert env["type"]=="channels.manage" and env["nonce"]==self.headers["X-Today-CRM-Delivery"]
            signed=self.headers["X-Today-CRM-Timestamp"].encode()+b"."+data
            assert self.headers["X-Today-CRM-Signature"]=="sha256="+hmac.new(b"b"*43,signed,hashlib.sha256).hexdigest()
            cmd=env["data"]
            if cmd.get("fields",{}).get("name")=="rejected":
                self.send_response(409)
                self.end_headers()
                self.wfile.write(b'{"error":"channel_failed","provider":"hidden"}')
                return
            payload=json.dumps(dict(channels=[dict(id="site",name="QA",channel="website",status="active",
                enabled=cmd["action"]!="disconnect",snippet="<script></script>",token="hidden")],
                schemas=[dict(channel="website",available=True,fields=[])],secret="hidden")).encode()
            self.send_response(200)
            self.send_header("Content-Length",str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)
            return
        deliveries.append((self.headers, data))
        self.send_response(503 if len(deliveries)==1 or b"offline-test" in data else 204)
        self.end_headers()

receiver = http.server.ThreadingHTTPServer(("127.0.0.1", 0),Receiver)
threading.Thread(target=receiver.serve_forever,daemon=True).start()
with tempfile.TemporaryDirectory() as work:
    with open(os.path.join(work,"connections.json"),"w") as f:
        json.dump([],f)
    server = subprocess.Popen([os.path.abspath(sys.argv[1])], cwd=work,
                              env=dict(os.environ, CRM67_CONNECTIONS_FILE=os.path.join(work,"connections.json"), CRM67_WEBHOOKS="1", CRM67_AUTOREPLY="1", CRM67_MAILINGS="1", CRM67_PUBLIC_URL="https://crm.example.test", TODAY_CRM_WEBHOOK_ALLOWED_HOSTS="127.0.0.1", TODAY_CRM_COMMS_MEDIA_ALLOWED_HOSTS="127.0.0.1", TODAY_CRM_GUESTS="1", HOST="127.0.0.1", PORT=str(port)))
    try:
        for i in range(150):
            assert server.poll() is None
            try:
                assert call("status") == {"setup": True, "database": "postgresql"}
                break
            except ConnectionRefusedError:
                time.sleep(.1)
        else:
            raise TimeoutError("server")
        call("me", status=401)
        credentials = dict(email="pg@example.test", password="Example-pass-12345")
        call("setup", dict(credentials, name="Test"), status=403, Origin="https://other.invalid")
        assert call("setup", dict(credentials, name="Test"))["role_kind"] == "owner"
        assert call("me")["email"] == credentials["email"]
        assert call("status")["setup"] is False
        for path in ["pipelines", "pipeline-groups", "pipeline-favorites", "users", "user-groups",
                     "custom-fields", "me/deal-filters", "stages?pipeline_id=1", "tasks", "inbox"]:
            assert isinstance(call(path), list)
        assert call("pipeline-favorites/1", {}, "PUT") == [1]
        assert call("pipeline-favorites", dict(ids=[1]), "PUT") == [1]
        call("pipeline-favorites", dict(ids=[1,1]), "PUT", status=400)
        assert call("pipeline-favorites/1", method="DELETE") == []
        report = call("me/reports", dict(name="Day", tab="day", filters={"mine":True}), status=201)
        saved = "me/reports/" + str(report["id"])
        assert call(saved, dict(name="Today"), "PATCH")["filters"]["mine"]
        call("me/reports", dict(name="Today", tab="day", filters={}), status=409)
        criteria = dict.fromkeys("preset name owner source tag priceFrom priceTo createdFrom createdTo".split(), "")
        criteria["stageIds"] = []
        item = call("me/deal-filters", dict(name="Test", filter=criteria))
        assert call("me/deal-filters", dict(name="test", filter=criteria))["id"] == item["id"]
        call("me/deal-filters/" + str(item["id"]), method="DELETE")
        assert call("me/deal-filters") == []
        assert call("settings")["currency"] == "RUB"
        assert call("tag-colors") == {}
        call("me/theme", dict(theme="light"), "PUT")
        assert call("me")["theme"] == "light"
        for days in [1,30,3]:
            assert call("me/ping-days",dict(days=days),"PUT")=={"days":days}
            assert call("me")["ping_days"]==days
        for days in [0,31,1.5,"2"]:
            call("me/ping-days",dict(days=days),"PUT",status=400)
        call("me/presence", {},status=204)
        assert call("settings", dict(name="Test CRM"), "PATCH")["name"] == "Test CRM"
        call("settings", dict(currency="invalid"), "PATCH", status=400)
        company = call("companies", dict(name="Test"))["id"]
        contact = call("contacts", dict(name="A", company_id=company))["id"]
        deal = call("deals", dict(name="Sale", stage_id=1, contact_id=contact, owner_id=1))["id"]
        call(f"deals/{deal}", dict(price=450), "PATCH")
        assert call("deals/board?pipeline_id=1")["amount"] == 450
        for criteria, expected in [({"priceTo":449},0),({"preset":"won"},0),({"owners":[1],"stageIds":[1],"preset":"mine","tasks":"none","priceFrom":"450","name":"Sale","fields":{"888":[""]}},1),({"ids":[]},0)]:
            qs=urlencode(dict(filter=json.dumps(criteria),q="Sale",pipeline_id="all",sort="funnel",range="2020-01-01T00:00:00Z~"))
            assert call("deals/board?"+qs)["count"] == expected
            assert len(call("deals?"+qs)) == expected
        assert call(f"deals/{deal}")["contact_ids"] == [contact]
        assert call("deals/facets?pipeline_id=1")["tags"]==[]
        cols=call("me/deal-columns",dict(columns=["name","price"],widths={"name":5000}),"PUT")
        assert call("me/deal-columns")==cols=={"columns":["name","price"],"widths":{"name":900}}
        assert call("tag-colors",dict(tag="New",color="#AA33FF"),"PUT")["new"]=="#aa33ff"
        call("tag-colors",dict(tag="New",color=""),"PUT")
        reason=call("loss-reasons",dict(name="Тест"),status=201)["id"]
        call("loss-reasons",dict(name="тЕст"),status=409)
        ids=[x["id"] for x in call("loss-reasons")][::-1]
        assert call("loss-reasons/order",dict(ids=ids),"PUT")[0]["id"]==reason
        assert call(f"loss-reasons/{reason}",dict(name="Closed",hidden=True),"PATCH")["reason"]["hidden"]==1
        call(f"loss-reasons/{reason}",method="DELETE")
        call("stages/1/triggers",dict(action="stage",config={"stage_id":1}),status=400)
        rule=call("stages/1/triggers",dict(action="tag",config={"tags":"auto"}),status=201)["id"]
        assert call(f"triggers/{rule}/apply",{})=={"total":1,"done":1}
        assert call("deals/facets?pipeline_id=1")["tags"]==[["auto",1]]
        call(f"triggers/{rule}",dict(action="tag",event="idle",idle_days=5,config={"tags":"idle"}),"PATCH")
        assert call("pipelines/1/triggers")[0]["idle_days"]==5
        call("stages/1/automation",dict(task_title="Follow up",due_days=1),"PUT")
        assert call("pipelines/1/automations")[0]["task_title"]=="Follow up"
        call("stages/1/automation",method="DELETE")
        call(f"triggers/{rule}",method="DELETE")
        assert not call("pipelines/1/triggers")
        assert not call("me/donate-reminder")["due"]
        call("me/share-reminder/seen", {})
        fid = json.loads(transfer(f"deal/{deal}", b"attachment", 201))["id"]
        assert transfer(f"{fid}/download") == b"attachment"
        transfer(f"{fid}/view", status=415)
        png = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        def set_skin(image,expected):
            manifest=json.dumps(dict(skin=dict(format=1,name="Night",tokens={"--text":"#fff","--surface":"#000"},logo="logo.png"),
                                     files=[dict(name="logo.png",size=len(image))])).encode()
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
            conn.request("PUT","/api/me/custom-skin",len(manifest).to_bytes(4,"big")+manifest+image,
                         {"Content-Type":"application/octet-stream","Cookie":cookie})
            res=conn.getresponse()
            body=res.read()
            assert res.status==expected,(res.status,body[:150])
            conn.close()
        call("me/skin",dict(skin="custom"),"PUT",status=400)
        set_skin(png,200)
        call("me/skin",dict(skin="custom"),"PUT")
        assert call("me")["skin"]=="custom"
        set_skin(b"not an image",400)
        assert call("me/custom-skin")["skin"]["name"]=="Night"
        logo_path="me/custom-skin/files/logo.png"
        conn=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
        conn.request("GET","/api/"+logo_path,headers={"Cookie":cookie})
        res=conn.getresponse()
        logo=res.read()
        assert res.status==200 and logo.startswith(png[:8]),(res.status,logo[:100])
        conn.close()
        call("me/custom-skin",method="DELETE")
        assert call("me")["skin"]==""
        call(logo_path,status=404)
        photo = json.loads(transfer(f"company/{company}", png, 201, "image.png"))["id"]
        assert transfer(f"{photo}/view").startswith(b"\x89PNG")
        assert transfer(f"{photo}/preview").startswith(b"\xff\xd8")
        other = json.loads(transfer(f"contact/{contact}", b"separate", 201))["id"]
        assert call("files?kind=all")["total"] == 3
        assert call("files?kind=deal&q=Sale")["items"][0]["id"] == fid
        assert call("file-targets?kind=deal&q=Sale")[0]["id"] == deal
        assert call("files?kind=contact&q=no-match")["total"] == 0
        call(f"deals/{deal}/notes", dict(body="Wrong", attachment_ids=[other]), status=400)
        call(f"entity-notes/company/{company}", dict(body="Company note"))
        assert call(f"companies/{company}")["notes"][0]["body"] == "Company note"
        note = call(f"deals/{deal}/notes", dict(body="Hello", attachment_ids=[fid, fid]))
        call(f"deals/{deal}/communications", dict(kind="call", direction="incoming", body="Text", attachment_ids=[fid]))
        card = call(f"deals/{deal}")
        assert "stored_name" not in card["attachments"][0]
        for group in ("notes", "communications"):
            assert card[group][0]["attachments"] == card["attachments"]
        call(f"deals/{deal}/notes/{note['id']}", dict(pinned=True), "PATCH")
        assert call(f"deals/{deal}")["notes"][0]["pinned"] == 1
        assert card["notes"][0]["body"] == "Hello"
        assert card["communications"][0]["body"] == "Text"
        cid=card["communications"][0]["id"]
        entry=f"deals/{deal}/communications/{cid}"
        call(entry,dict(attachment_ids=[other]),"PATCH",400)
        assert call(entry,dict(body="Reviewed",important=True),"PATCH")["important"]
        assert call(f"deals/{deal}/communications?limit=1")[0]["body"]=="Reviewed"
        call(entry,dict(body="Text",important=False),"PATCH")
        call(f"deals/{deal}/conversations/abcdefghijklmnopqrstuv/seen",dict(through_id=cid),status=404)
        assert call(f"deals/{deal}/communications?limit=1")[0]["body"]=="Text"
        assert not call(f"deals/{deal}/communications?before=1")
        call(f"deals/{deal}/communications?before=0",status=400)
        assert call(f"deals/{deal}/conversations")["contacts"][0]["id"]==contact
        for area,record in (("deals",deal),("contacts",contact),("companies",company)):
            assert call(f"{area}/{record}")["activity_total"]>0
            assert len(call(f"{area}/{record}/activity?limit=1"))==1
            assert not call(f"{area}/{record}/activity?before=1")
        task = call("tasks", dict(title="Call", deal_id=deal, due_at="2020-01-01", important=True, attachment_ids=[fid], checklist=["First"]))["id"]
        assert call("tasks")[0]["attachments"][0]["id"] == fid
        assert call("tasks")[0]["id"] == task
        base = f"tasks/{task}/checklist"
        first = call(base)["items"][0]["id"]
        call(base, dict(text="Second"))
        call(f"{base}/{first}", dict(done=True), "PATCH")
        assert call("tasks")[0]["checklist_done"] == 1
        assert len(call(f"{base}/{first}", method="DELETE")["items"]) == 1
        assert call("tasks/facets")["stages"][0]["id"] == 1
        assert call("entity-list?kind=all")["total"] == 2
        assert not call("entity-list?kind=contact&preset=no_deals")["items"]
        assert call("entity-list?kind=contact&preset=overdue")["items"][0]["id"] == contact
        call("me/entity-columns", dict(kind="contact", columns=["name","phone"]), "PUT")
        assert call("me/entity-columns?kind=contact")["columns"] == ["name","phone"]
        assert call("tasks/counts?important=1&owners=1")["overdue"] == 1
        assert not call("tasks?owners=2")
        assert call("tasks?state=today&today=2019-12-31~2020-01-02")[0]["id"] == task
        assert not call("tasks?state=open&due=~2019-01-01")
        call(f"tasks/{task}", method="DELETE")
        assert not call("tasks")
        assert call("trash/tasks")[0]["name"] == "Call"
        call(f"tasks/{task}/restore", {})
        assert call("tasks")[0]["id"] == task
        assert call("search?q=sale")["totals"]["deals"] == 1
        call(f"deals/{deal}", dict(reason="Not a fit"), method="DELETE")
        assert not call("deals")
        assert call("trash/deals")[0]["id"] == deal
        call(f"deals/{deal}/restore", {})
        assert call("deals?stage_id=1")[0]["id"] == deal
        assert not call("deals?stage_id=2")
        links=f"deals/{deal}/contacts"
        call(links,dict(contact_id=contact),status=409)
        extra=call(links+"/new",dict(name="Retired",email="old@example.test"),status=201)["id"]
        call(links+f"/{contact}",method="DELETE")
        assert call(f"deals/{deal}")["contact_id"]==extra
        call(links,dict(contact_id=contact),status=201)
        call(links+f"/{extra}",method="DELETE")
        assert call(f"deals/{deal}")["contact_id"]==contact
        assert call(f"deals/{deal}/related")==[]
        call(f"contacts/{extra}", method="DELETE")
        assert call("trash/entities?kind=contact")[0]["id"] == extra
        call(f"contacts/{extra}/restore", {})
        assert call("search?q=old%40example.test")["contacts"][0]["id"] == extra
        lead = call("inbox", dict(title="Request", pipeline_id=1, company_name="New",
                                   contact_name="Guest", email="guest@example.test"))["id"]
        call(f"inbox/{lead}/reject", {})
        assert not call("inbox")
        call(f"inbox/{lead}/restore", {})
        call(f"inbox/{lead}/accept", dict(stage_id=999), status=400)
        assert call("inbox")[0]["id"] == lead
        call(f"inbox/{lead}/accept", dict(stage_id=1, owner_id=999), status=400)
        assert len(call("companies")) == 1
        converted = call(f"inbox/{lead}/accept", dict(stage_id=1))["deal_id"]
        assert call(f"deals/{converted}")["name"] == "Request"
        call(f"inbox/{lead}/accept", dict(stage_id=1), status=409)
        assert len(call("deals")) == 2
        quick = call("deals/quick", dict(name="Quick", stage_id=1, company_name="Store",
                                        contact_name="Ivan", contact_email="ivan@example.test"))["id"]
        assert call(f"deals/{quick}")["contacts"][0]["name"] == "Ivan"
        call("deals/quick", dict(stage_id=1, company_name="Rollback",
                                contact_email="ivan@example.test"), status=409)
        assert not call("companies?q=Rollback")
        assert call("duplicates/similar?kind=contact&email=ivan%40example.test")[0]["name"] == "Ivan"
        twin = call("companies", dict(name="Test"))["id"]
        pair = [company, twin]
        assert any(g["ids"] == pair for g in call("duplicates?kind=company"))
        call("duplicates/dismiss", dict(kind="company", ids=pair))
        assert all(g["ids"] != pair for g in call("duplicates?kind=company"))
        def combine(kind, target, source):
            merged = call("merge", dict(kind=kind, target_id=target, source_ids=[source], values={"name":"Joined"}, custom={}))
            assert call("merges?kind="+kind)[0]["id"] == merged["merge_id"]
            return "merges/%s/undo" % merged["merge_id"]
        undo = combine("company", twin, company)
        assert call(f"contacts/{contact}")["company_id"] == twin
        assert call(f"companies/{twin}")["notes"][0]["body"] == "Company note"
        call(undo,{})
        assert call(f"contacts/{contact}")["company_id"] == company
        assert call(undo,{},status=410)["error"] == "Объединение уже отменено"
        other_contact = call("contacts",dict(name="Another"))["id"]
        undo = combine("contact", other_contact, contact)
        assert call(f"deals/{deal}")["contact_id"] == other_contact
        call(undo,{})
        assert call(f"deals/{deal}")["contact_id"] == contact
        undo = combine("company",twin,company)
        call(f"companies/{twin}",dict(name="Updated"),"PATCH")
        call(undo,{},status=409)
        assert call(f"companies/{twin}")["name"] == "Updated"
        hooks = "integrations/webhooks"
        settings_hook = dict(url=f"http://127.0.0.1:{receiver.server_port}/hook",name="Test",events=["lead.created","deal.stage_changed"])
        call(hooks,dict(settings_hook,url="http://192.168.1.1/"),status=400)
        created_hook = call(hooks,settings_hook,status=201)
        hook_path = hooks + "/" + str(created_hook["id"])
        assert "secret" not in call(hooks)[0]
        call(hook_path+"/test",{},status=202)
        for _ in range(100):
            if len(deliveries)>=2: break
            time.sleep(.1)
        assert len(deliveries)==2
        headers, data = deliveries[1]
        signed = headers["x-today-crm-timestamp"].encode()+b"."+data
        assert headers["x-today-crm-signature"]=="sha256="+hmac.new(created_hook["secret"].encode(),signed,hashlib.sha256).hexdigest()
        assert json.loads(data)["type"]=="test.ping"
        assert deliveries[0][0]["x-today-crm-delivery"]==headers["x-today-crm-delivery"]
        assert call(hook_path+"/deliveries")[0]["attempts"]==2
        form_path = "pipelines/1/forms"
        form = call(form_path, dict(title="Site"),status=201)
        assert call(form_path)[0]["token"] == form["token"]
        public = "public/forms/"+form["token"]
        owner, cookie = cookie, ""
        stamp = call(public)["stamp"]
        assert "id" not in call(public,dict(website_hidden="spam"),status=201)
        payload = dict(stamp=stamp,email="Visitor@example.test",message="Request")
        lead = call(public,payload,status=201)["id"]
        assert call(public,payload,status=201)["id"] == lead
        cookie = owner
        assert not any(item["id"] == lead for item in call("inbox"))
        row = call("inbox?state=suspicious")[0]
        assert row["id"] == lead and row["repeats"] == 1 and "2 секунд" in row["suspicious"]
        assert any(n["id"]=="suspicious" for n in call("notifications"))
        call(f"inbox/{lead}/not-spam",{})
        call(f"inbox/{lead}/reject",{})
        call("forms/"+str(form["id"]),dict(title="Site",active=False),"PATCH")
        call(public,status=404)
        call(public,payload,status=404)
        assert call(hook_path+"/deliveries")[0]["event_type"] == "lead.created"
        call(hook_path,dict(active=False),"PATCH")
        assert call(hook_path+"/rotate-secret",{})["secret"] != created_hook["secret"]
        call(hook_path,method="DELETE")
        assert call(hooks)==[]
        call("unknown", status=501)
        previous = cookie
        call("logout", {})
        cookie = previous
        call("me", status=401)
        assert call("login", credentials)["id"] == 1
        from datetime import date, timedelta
        today = date.today()
        period = f"from={today-timedelta(days=2)}&to={today+timedelta(days=2)}"
        config = call("reports/settings?pipeline_id=1")
        options = dict(config["settings"],pipeline_id=1,roles={"1":"first_touch"},work_start="09:30")
        call("reports/settings",options,"PUT")
        call("reports/settings",dict(options,roles={"999999":"ping"},work_start="08:00"),"PUT",status=400)
        config = call("reports/settings?pipeline_id=1")
        assert config["roles"]["1"] == "first_touch" and config["settings"]["work_start"] == "09:30"
        day = call("reports/day?pipeline_ids=1")
        assert day["owner"]["id"] == 1 and day["overdue"]["ids"] == [task]
        assert day["important"]["total"] == 1 and len(day["work"]["hours"]) == 24
        week = call("reports/day?period=week&pipeline_ids=1")
        assert len(week["timeline"]["days"]) == 7
        assert call("reports/team?pipeline_ids=1")["rows"][0]["overdue"] == 1
        call("reports/day?pipeline_ids=98765",status=403)
        journal = "reports/journal"
        assert call(journal+"?"+period+"&types=created&limit=1")[0]["type"] == "created"
        assert not call(journal+"?"+period+"&types=none")
        stats = call(journal+"/summary?"+period)
        assert stats["users"][0]["actions"] > 0 and stats["work"]["start"] == "09:30"
        assert len(stats["users"][0]["hours"]) == 24
        report = "reports?tab=ceo&pipeline_ids=1&" + period
        stages = call("stages?pipeline_id=1")
        won = next(s["id"] for s in stages if s["kind"] == "won")
        control = call(report.replace("tab=ceo","tab=control"))
        assert control["control_facets"]["overdue"]["total"] == 1
        more = urlencode(dict(token=control["rows_token"],list="control",mode="overdue",limit=1))
        assert call("report-rows?"+more)["items"][0]["id"]==deal
        call(f"deals/{deal}", dict(stage_id=won), "PATCH")
        cards = {c["key"]: c["value"] for c in call(report)["ceo"]["cards"]}
        assert cards["leads"] == "3" and cards["amount"] == "450 RUB"
        rop = call(report.replace("tab=ceo","tab=rop"))
        assert rop["total"]["won_period"]==1 and rop["total"]["revenue"]==450 and rop["total"]["leads"]==3
        assert sum(x["now"] for x in rop["funnel"])==3
        compare = call("reports/compare?pipeline_ids=1&"+period)
        manager = next(x for x in compare["managers"] if x["id"]==1)
        assert manager["values"]["revenue"]["v"] == 450
        assert all(metric["key"] in manager["values"] for metric in compare["metrics"])
        call("me/report-prefs", dict(state={"tab":"ceo"}), "PUT")
        assert call("me/report-prefs")["state"]["tab"] == "ceo"
        pipe = call("pipelines", dict(name="Projects"))["id"]
        stage = call("stages", dict(name="Review", pipeline_id=pipe, position=0))["id"]
        stages = call(f"stages?pipeline_id={pipe}")
        assert stages[0]["id"] == stage
        order = [s["id"] for s in stages if s["kind"] == "active"][::-1]
        call(f"pipelines/{pipe}/stage-order", dict(ids=order), "PUT")
        assert call(f"stages?pipeline_id={pipe}")[0]["id"] == order[0]
        call(f"pipelines/{pipe}/stage-order", dict(ids=[stage, stage]), "PUT", 400)
        call(f"stages/{stages[-1]['id']}", {}, "DELETE", 400)
        assert call(f"stages/{stage}", {}, "DELETE")["moved"]==0
        call(f"pipelines/{pipe}", dict(archived=True), "PATCH")
        field = call("custom-fields", dict(entity_type="deal", name="Plan",
                                          field_type="select", options=["A", "B"]))["id"]
        call(f"custom-fields/{field}/values/{deal}", dict(value="B"), "PUT")
        assert call(f"deals/{deal}")["custom_fields"][0]["value"] == "B"
        call(f"custom-fields/{field}",dict(name="Plan",options=["A"]), "PATCH",400)
        assert call(f"custom-fields/{field}",dict(name="Plan",options=["B","A"]), "PATCH")["id"]==field
        assert call("deals/next-number")["number"] > quick
        assert any(r["code"] == "tasks.edit" for r in call("rights"))
        role = call("roles", dict(kind="staff", name="Team", deal_scope="own",
                                  pipeline_scope="assigned", rights=["tasks.create"]))["id"]
        group = call("user-groups", dict(name="Support"))["id"]
        call(f"user-groups/{group}", dict(name="Service"), "PATCH")
        employee = dict(name="Employee", email="staff@example.test", password="Example-pass-12345",
                        pipeline_ids=[1], group_id=group, role_id=role)
        uid = call("users", employee)["id"]
        assert call(f"access-history?type=user&id={uid}")
        assert next(row for row in call("users") if row["id"] == uid)["group_name"] == "Service"
        owner = cookie
        call("login", employee)
        assert call("me/reports") == []
        call(saved, method="DELETE", status=404)
        assert call("me")["role_id"] == role
        assert not call("deals")
        call(report, status=403)
        call("report-rows?"+more,status=403)
        call("reports/compare?pipeline_ids=1&"+period,status=403)
        call("integrations/webhooks",status=403)
        call("maintenance",status=404)
        call("maintenance/run",{},status=404)
        call("migration",status=403)
        source_csv(status=403)
        call("migration/connect",dict(url="invalid",token="bad"),status=403)
        call("migration/token",dict(jobId=1,token="bad"),status=403)
        call("trash/expiring",status=403)
        call("trash/purge",dict(confirm=True,items=[]),status=403)
        call("settings/message-templates",status=403)
        call("settings/auto-replies",dict(kind="first",text="Hi"),status=403)
        call("pipelines/1/forms",status=403)
        call("import/deals.csv",dict(csv="name\nBad",pipeline_id=1),status=403)
        call("import/companies.csv",dict(csv="name\nBad"),status=403)
        call("export/deals.csv",status=403)
        call("export/contacts.csv",status=403)
        call("pipelines/1/copy-preview",status=403)
        call("pipelines/1/copy",dict(name="Forbidden"),status=403)
        call("pipelines", dict(name="Blocked"), status=403)
        call("roles", status=403)
        call("users/1/disable", {}, status=403)
        call("files", status=403)
        transfer(f"{fid}/download", status=403)
        transfer(f"deal/{deal}", b"denied", 403)
        staff = cookie
        cookie = owner
        assert call("me/reports")[0]["name"] == "Today"
        call(saved, method="DELETE")
        changes = dict(name="Updated", rights=["tasks.edit"], pipeline_scope="assigned", deal_scope="own")
        edited = call(f"roles/{role}", changes, "PATCH")
        assert edited["users"] == 1 and "tasks.edit" in edited["rights"]
        call(f"roles/{role}", method="DELETE", status=409)
        builtin = next(r["id"] for r in call("roles") if r["kind"] == "owner")
        call(f"roles/{builtin}", changes | {"name": "Blocked"}, "PATCH", status=403)
        call(f"roles/{builtin}", method="DELETE", status=403)
        replacement = call("roles", changes | {"kind":"staff", "name":"New"})["id"]
        assert call(f"roles/{role}?move_to={replacement}", method="DELETE")["moved"] == 1
        call(f"access-history?type=role&id={role}", status=404)
        assert any("Updated" in event["event"] for event in call("reports/journal?types=access"))
        cookie = staff
        assert call("me")["role_id"] == replacement
        cookie = owner
        call(f"users/{uid}/password", dict(password="short"), status=400)
        call(f"users/{uid}/password", dict(password="New-pass-12345"))
        subprocess.run(["psql", "-X", "-d", "http_test", "-v", "ON_ERROR_STOP=1", "-c",
                        f"INSERT INTO api_keys(name,token_hash,prefix,scopes_json,user_id,kind) VALUES ('key','fake','test','[]',{int(uid)},'personal')"], check=True)
        assert call(f"users/{uid}/revoke-keys", {})["revoked"] == 1
        assert call(f"users/{uid}/revoke-keys", {})["revoked"] == 0
        cookie = staff
        call("me", status=401)
        call("login", employee, status=401)
        call("login", employee | {"password":"New-pass-12345"})
        staff = cookie
        cookie = owner
        call(f"users/{uid}/disable", {})
        cookie = staff
        call("me", status=401)
        cookie = owner
        call("users/1/disable", {}, status=409)
        api_keys = "integrations/keys"
        call(f"deals/{deal}/communications", dict(kind="call",direction="incoming",body="More"))
        sync = call(api_keys,dict(name="V4",scopes=["crm:read","fields:write"]),status=201)
        # Exercise additional filter cases in a separate integration's quota.
        filter_key = call(api_keys,dict(name="Filters",scopes=["crm:read"]),status=201)
        analytics=call(api_keys,dict(name="Analytics",scopes=["crm:read"]),status=201)
        analytics_headers={"Authorization":"Bearer "+analytics["token"]}
        filter_headers = {"Authorization":"Bearer "+filter_key["token"]}
        sync_headers = {"Authorization":"Bearer "+sync["token"]}
        writer = call(api_keys, dict(name="Site",scopes=["leads:write"]),status=201)
        reader = call(api_keys, dict(name="Sync",scopes=["deals:read","deals:write"]),status=201)
        assert all("token" not in k and "token_hash" not in k for k in call(api_keys))
        write_headers = {"Authorization":"Bearer "+writer["token"],"Idempotency-Key":"test-id"}
        read_headers = {"Authorization":"Bearer "+reader["token"]}
        cookie = ""
        call("v4/users",**write_headers,status=403)
        assert call("v4/account?with=task_types,users_groups",**sync_headers)["id"]==1
        assert call("v4/users/1",**sync_headers)["rights"]["is_admin"]
        assert call("v4/leads/pipelines/1/statuses",**sync_headers)["_embedded"]["statuses"]
        assert call("v4/leads/custom_fields",**sync_headers)["_embedded"]["custom_fields"][0]["id"]==field
        def update_field(value):
            return dict(id=deal,custom_fields_values=[dict(field_id=field,values=[dict(value=value)])])
        call("v4/leads",[update_field("A"),update_field("Bad")],"PATCH",status=400,**sync_headers)
        cookie=owner
        assert call(f"deals/{deal}")["custom_fields"][0]["value"]=="B"
        cookie=""
        assert call(f"v4/leads/{deal}",update_field("A"),"PATCH",**sync_headers)["id"]==deal
        card4=call(f"v4/leads/{deal}?with=contacts",**sync_headers)
        assert card4["_embedded"]["contacts"][0]["id"]==contact
        assert card4["custom_fields_values"][0]["values"][0]["value"]=="A"
        assert "stage_path" not in card4["_embedded"]
        timing=call(f"v4/leads/{deal}?with=contacts,stage_times",**filter_headers)
        steps=timing["_embedded"]["stage_path"]
        times=timing["_embedded"]["stage_times"]
        assert steps and steps[-1]["left_at"] is None and steps[-1]["next_status_id"] is None
        assert steps[-1]["entered_at"]==timing["status_entered_at"]
        assert sum(t["visits"] for t in times)==len(steps)
        assert all(0<=t["business_seconds"]<=t["seconds"] for t in steps)
        assert all(a["left_at"]==b["entered_at"] and a["next_status_id"]==b["status_id"] for a,b in zip(steps,steps[1:]))
        detail=call(f"v4/leads?filter[id]={deal}&with=stage_times",**filter_headers)["_embedded"]["leads"][0]
        assert [x["status_id"] for x in detail["_embedded"]["stage_path"]]==[x["status_id"] for x in steps]
        stage4=card4["status_id"]
        call(f"v4/contacts?filter[id]={contact}&filter[preset]=no_deals",**filter_headers,status=204)
        call("v4/companies?filter[id]=999999&filter[preset]=overdue",**filter_headers,status=204)
        call("v4/leads?filter[tags][]=nonexistent-63526",**filter_headers,status=204)
        selector=f"v4/leads?filter[id]={deal}&filter[statuses][0][pipeline_id]=1&filter[statuses][0][status_id]={stage4}"
        assert call(selector+f"&filter[custom_fields][{field}][]=B&filter[custom_fields][{field}][]=A",**filter_headers)["_embedded"]["leads"][0]["id"]==deal
        call(selector+f"&filter[custom_fields][{field}]=B",**filter_headers,status=204)
        call(selector.replace(f"status_id]={stage4}","status_id]=999999"),**filter_headers,status=204)
        assert call(selector+"&filter[statuses][1][pipeline_id]=1",**filter_headers)["_embedded"]["leads"]
        call("v4/tasks?filter[state]=overdue&filter[pipeline_id]=999999&filter[complete_till][from]=1",**filter_headers,status=204)
        call("v4/events?filter[value_after][leads_statuses][0][status_id]=999999",**filter_headers,status=204)
        assert call("v4/events?filter[value_after][leads_statuses][0][pipeline_id]=1",**filter_headers)["_embedded"]["events"]
        page4=call(f"v4/leads?limit=1&with_total=1&filter[id][]={deal}&filter[id][]={quick}&order[id]=asc",**sync_headers)
        assert page4["_total_items"]==2 and page4["_embedded"]["leads"][0]["id"]==deal
        assert call(page4["_links"]["next"]["href"].removeprefix("/api/"),**sync_headers)["_embedded"]["leads"][0]["id"]==quick
        call("v4/leads?filter[id][]=987654321",**sync_headers,status=204)
        assert call(f"v4/contacts/{contact}?with=leads",**sync_headers)["_embedded"]["leads"]
        call(f"v4/companies/{company}",status=404,**sync_headers)
        assert call(f"v4/companies/{twin}",**sync_headers)["id"]==twin
        assert call(f"v4/companies/{twin}/notes",**sync_headers)["_embedded"]["notes"]
        notes4=call(f"v4/leads/{deal}/notes?filter[note_type][]=call_in&filter[note_type][]=common&filter[note_type][]=attachment",**sync_headers)["_embedded"]["notes"]
        assert any(n["note_type"]=="common" and "is_pinned" in n for n in notes4)
        assert any(n["note_type"]=="call_in" and n["params"]["text"]=="More" and n["id"]>1000000000 and not n["is_important"] for n in notes4)
        assert all(n["note_type"] in ("common","call_in","attachment") and n["entity_id"]==deal for n in notes4)
        attachment4=next(n for n in notes4 if n["id"]==2000000000+fid)
        assert attachment4["params"]["file_size"]==len(b"attachment")
        files4=next(n for n in notes4 if n["id"]==1000000000+cid)["params"]["attachments"]
        assert files4[0]["id"]==fid and "stored_name" not in files4[0]
        assert [n["created_at"] for n in notes4]==sorted(n["created_at"] for n in notes4)
        assert call("v4/tasks?with=checklist",**sync_headers)["_embedded"]["tasks"]
        assert call("v4/leads/unsorted?filter[state]=all",**sync_headers)["_total_items"]>=1
        assert call("v4/today/report?pipeline_id=1&with=deals&"+period,**sync_headers)["total"]["revenue"]==450
        assert call("v4/today/report/compare?pipeline_id=1&"+period,**sync_headers)["metrics"]
        reaction=call("v4/today/reaction?pipeline_id=1&"+period,**sync_headers)
        assert reaction["total"]["leads"]==3
        assert reaction["inbox"]["received"]>=1 and reaction["inbox"]["resolved"]>=1
        assert reaction["inbox"]["median_seconds"]>=0
        assert set(reaction["working_hours"])==set(reaction["off_hours"])==set(reaction["total"])
        late=next(row for row in reaction["overdue_tasks"] if row["responsible_user_id"]==1)
        assert late["count"]>=1 and late["oldest_due_at"]==late["tasks"][0]["complete_till"]
        assert any(t["id"]==task and t["entity_id"]==deal and t["entity_type"]=="leads" and t["overdue_seconds"]>0 for t in late["tasks"])
        assert call("v4/today/stage_times?pipeline_id=1&"+period,**sync_headers)["_embedded"]["stages"]
        def analytics_get(path,status=200):
            return call("v4/opencrm/"+path,**analytics_headers,status=status)
        empty=analytics_get("reaction?filter[pipeline_id][0]=1&filter[responsible_user_id][]=999999&"+period)
        assert not empty["overdue_tasks"] and empty["total"]["leads"]==0 and empty["inbox"]==reaction["inbox"]
        assert empty["work_hours"]["work_start"]=="09:30"
        old=analytics_get("report?to=2025-03-01&pipeline_id=1&responsible_user_id=1,2")
        assert old["period"]["from"]=="2025-01-31" and "deals" not in old
        assert old["responsible_user_id"]==[1,2]
        analytics_get("report?to=2025-02-30",400)
        analytics_get("report?filter[pipeline_id][]=999999",404)
        analytics_get("stage_times",404)
        all_times=analytics_get("stage_times?pipeline_id=1")
        assert all_times["from"] is None and all_times["to"] is None
        assert all_times["work_hours"]==empty["work_hours"]
        no_times=analytics_get("stage_times?pipeline_id=1&filter[responsible_user_id][]=999999&from=0&to=100")
        assert no_times["from"]==0 and no_times["to"]==100
        assert all(s["leads_now"]==0 and s["median_seconds"] is None for s in no_times["_embedded"]["stages"])
        # A visit can begin before the selected second and end within it.
        sample=int(sql(f"INSERT INTO deals(name,stage_id,owner_id,created_at) VALUES ('Boundary',{won},1,to_timestamp(1700000000)) RETURNING id","http_test"))
        sql(f"""INSERT INTO deal_stage_history(deal_id,to_pipeline_id,to_stage_id,to_stage_name,user_id,created_at)
          VALUES ({sample},1,1,'Start',1,to_timestamp(1700000000)),({sample},1,{won},'Won',1,to_timestamp(1700000061))""","http_test")
        boundary=analytics_get("stage_times?pipeline_id=1&from=1700000061&to=1700000061")
        by_stage={s["status_id"]:s for s in boundary["_embedded"]["stages"]}
        assert by_stage[1]["entered_in_period"]==0 and by_stage[1]["passed_through"]==1
        assert by_stage[1]["exits"]["won"]==1 and by_stage[1]["median_seconds"]==61
        assert by_stage[won]["entered_in_period"]==1 and by_stage[won]["passed_through"]==0
        # Two incoming messages before the same answer represent one wait.
        sql(f"""INSERT INTO deal_communications(deal_id,user_id,kind,direction,body,created_at)
          VALUES ({sample},1,'email','incoming','Before first touch','2023-11-14 22:13:19'),
                 ({sample},1,'email','outgoing','Reminder','2023-11-14 22:13:23'),
                 ({sample},1,'email','outgoing','Reminder again','2023-11-14 22:13:25'),
                 ({sample},1,'email','incoming','One','2023-11-14 22:13:30'),
                 ({sample},1,'email','incoming','Two','2023-11-14 22:13:45'),
                 ({sample},NULL,'email','outgoing','Automatic','2023-11-14 22:14:00'),
                 ({sample},1,'email','outgoing','Reply','2023-11-14 22:15:00')""","http_test")
        report_sample=analytics_get("report?filter[pipeline_id][]=1&from=2023-11-15&to=2023-11-15&with=deals")
        row=next(d for d in report_sample["deals"] if d["id"]==sample)
        assert row["first_touch_at"]==1700000000 and row["reply_median_seconds"]==90,row
        assert row["idle_days"]>1  # Editing the card today never resets historical activity.
        assert row["followups"]==1 and report_sample["total"]["followups"]==1
        assert not row["has_open_task"] and not row["abandoned"] and row["replied"]
        assert report_sample["total"]["reply_count"]==1 and report_sample["total"]["reply_median_min"]==2
        assert len(report_sample["total"]["reaction_all"]["buckets"])==6
        # Credit the actual employee even when the owner filter excludes the deal owner.
        sql(f"""INSERT INTO deal_communications(deal_id,user_id,kind,direction,body,created_at)
          VALUES ({sample},{uid},'email','outgoing','Follow-up','2023-11-14 22:16:00')""","http_test")
        attributed=analytics_get(f"report/compare?pipeline_id=1&filter[responsible_user_id][]={uid}&from=2023-11-15&to=2023-11-15")
        assert [m["id"] for m in attributed["managers"]]==[uid],attributed
        activity=attributed["managers"][0]["values"]
        assert activity["messages"]=={"v":1,"prev":0} and activity["won"]["v"]==0,activity
        assert activity["overdue"]["prev"] is None and activity["pings"]["v"]==0
        sql(f"DELETE FROM deals WHERE id={sample}","http_test")
        feed_path=f"v4/today/communications?filter[lead_id]={deal}&limit=1"
        feed=call(feed_path,**sync_headers)
        assert feed["_embedded"]["communications"][0]["text"]=="More"
        token=feed["_page"]["next_cursor"]
        assert call(feed_path+"&cursor="+token,**sync_headers)["_embedded"]["communications"][0]["text"]=="Text"
        call(feed_path+"&cursor="+token+"&filter[kind]=email",status=400,**sync_headers)
        sql(f"UPDATE deals SET loss_reason='Historic' WHERE id={deal}", "http_test")
        expanded=call(f"v4/leads/{deal}?with=communications,contacts,loss_reason",**sync_headers)
        assert len(expanded["_embedded"]["communications"])==2
        assert expanded["communications_next_before_id"] is None
        assert expanded["_embedded"]["contacts"][0]["is_main"]
        historical=expanded["_embedded"]["loss_reason"]
        assert historical==[{"id":None,"name":"Historic","_links":{"self":{"href":"/api/v4/leads/loss_reasons"}}}]
        sql(f"UPDATE deals SET loss_reason='' WHERE id={deal}", "http_test")
        events=call(f"v4/events?filter[entity_id][]={deal}&filter[type][]=sale_field_changed",**sync_headers)["_embedded"]["events"]
        assert events[0]["value_after"][0]["sale_field_value"]["sale"]==450
        assert call("v4/events?filter[type][]=lead_status_changed",**sync_headers)["_embedded"]["events"][0]["entity_type"]=="lead"
        report4=call(f"v4/today/aggregate?entity=leads&group_by[]=pipeline_id&group_by[]=created_month&filter[id][]={deal}",**sync_headers)
        assert report4["_total"]["count"]==1 and report4["_total"]["price_sum"]==450
        assert report4["_embedded"]["groups"][0]["keys"]["pipeline_id"]==1
        assert call(f"v4/opencrm/history?filter[entity_type]=leads&filter[entity_id][]={deal}",**sync_headers)["_embedded"]["history"][0]["entity_id"]==deal
        call("v4/leads",[update_field("B")],"PATCH",**sync_headers)
        call("v1/deals",**write_headers,status=403)
        call("v1/leads",dict(pipeline_id=1),**read_headers,status=403)
        payload = dict(pipeline_id=1,contact_name="API")
        created = call("v1/leads",payload,**write_headers,status=201)
        assert not created["repeated"]
        assert call("v1/leads",payload,**write_headers) == dict(created,repeated=True)
        call("v1/leads",dict(payload,title="Changed"),**write_headers,status=409)
        assert call("v1/pipelines",**read_headers)["items"][0]["stages"]
        page = call("v1/deals?limit=1",**read_headers)
        assert len(page["items"])==1 and page["next_after"]==page["items"][0]["id"]
        assert call(f"v1/deals/{deal}",**read_headers)["id"]==deal
        call(f"v1/deals/{deal}/stage",dict(stage_id=stage),"PATCH",status=400,**read_headers)
        assert not call(f"v1/deals/{deal}/stage",dict(stage_id=1),"PATCH",**read_headers)["unchanged"]
        assert call(f"v1/deals/{deal}/stage",dict(stage_id=1),"PATCH",**read_headers)["unchanged"]
        again=call(f"v4/leads/{deal}?with=stage_times",**filter_headers)["_embedded"]
        assert again["stage_path"][-1]["status_id"]==1
        assert next(t["visits"] for t in again["stage_times"] if t["status_id"]==1)>=2
        cookie = owner
        call(f"deals/{deal}/contacts",dict(contact_id=other_contact),status=201)
        previous=call(f"deals/{deal}")
        call(f"deals/{deal}",dict(company_id=twin,tags="North,West"),"PATCH")
        card_task=call("tasks",dict(title="V4 contact",contact_id=contact))["id"]
        cookie=""
        by_customer=f"filter[id]={deal}&filter[company_id][]={twin}&filter[contact_id][0]=999999&filter[contact_id][1]={other_contact}"
        assert call("v4/leads?with_total=1&"+by_customer,**filter_headers)["_total_items"]==1
        assert call("v4/today/aggregate?entity=leads&group_by[]=company_id&"+by_customer,**filter_headers)["_total"]["count"]==1
        assert call(f"v4/leads?filter[id]={deal}&filter[contact_id]={contact}",**filter_headers)["_embedded"]["leads"][0]["id"]==deal
        call(f"v4/leads?filter[id]={deal}&filter[company_id]=999999",**filter_headers,status=204)
        call(f"v4/leads?filter[id]={deal}&filter[contact_id][]=999999",**filter_headers,status=204)
        call("v4/leads?filter[contact_id][bad]=1",**filter_headers,status=400)
        by_tags=call(f"v4/today/aggregate?entity=leads&group_by=tag,custom_field_{field}&filter[id]=999999,{deal}",**filter_headers)
        assert by_tags["_total"]["count"]==1 and by_tags["_total"]["price_sum"]==450,by_tags
        assert {(g["keys"]["tag"],g["keys"][f"custom_field_{field}"]) for g in by_tags["_embedded"]["groups"]}=={("North","B"),("West","B")},by_tags
        assert [g["keys"]["tag"] for g in by_tags["_embedded"]["groups"]]==["North","West"]
        ungrouped=call("v4/today/aggregate?entity=leads&filter[id]=999999",**filter_headers)
        assert ungrouped["_total_groups"]==1 and ungrouped["_embedded"]["groups"][0]["count"]==0,ungrouped
        call("v4/today/aggregate?entity=leads&group_by=custom_field_bad",**filter_headers,status=400)
        typed=f"filter[id]={card_task}&filter[entity_id]={contact}"
        call("v4/tasks?"+typed,**filter_headers,status=204)
        assert call("v4/tasks?filter[entity_type]=contacts&"+typed,**filter_headers)["_embedded"]["tasks"][0]["id"]==card_task
        groups=call(f"v4/today/aggregate?entity=tasks&group_by[0]=lead_id&group_by[1]=pipeline_id&group_by[2]=status_id&filter[id]={task}",**filter_headers)
        assert groups["_embedded"]["groups"][0]["keys"]==dict(lead_id=deal,pipeline_id=1,status_id=1),groups
        cookie=owner
        call(f"deals/{deal}/contacts/{other_contact}",method="DELETE")
        call(f"deals/{deal}",dict(company_id=previous.get("company_id"),tags=previous.get("tags","")),"PATCH")
        call(f"tasks/{card_task}",method="DELETE")
        call(api_keys+"/"+str(reader["id"]),method="DELETE")
        call("v1/deals",**read_headers,status=401)
        key = call("me/keys", dict(kind="personal", name="Read"), status=201)
        bearer = {"Authorization":"Bearer " + key["token"]}
        cookie = ""
        assert call("me", **bearer)["id"] == 1
        assert call(f"deals/{deal}", **bearer)["id"] == deal
        call("users", status=403, **bearer)
        call("me/keys", status=403, **bearer)
        call("tasks", dict(title="blocked"), status=403, **bearer)
        cookie = owner
        info = call("me/keys")[0]
        assert info["last_used_at"] and "token_hash" not in info and "token" not in info
        mcp=call("me/keys",dict(kind="mcp",name="Assistant"),status=201)
        agent={"Authorization":"Bearer "+mcp["token"]}
        def rpc(method,**params):
            return dict(jsonrpc="2.0",id=1,method=method,params=params)
        cookie=""
        call("mcp",rpc("ping"),status=401)
        call("mcp",rpc("ping"),status=403,**bearer)
        assert call("mcp",rpc("initialize",protocolVersion="2025-06-18"),**agent)["result"]["protocolVersion"]=="2025-06-18"
        tools=call("mcp",rpc("tools/list"),**agent)["result"]["tools"]
        fixture=json.loads((Path(__file__).resolve().parents[1]/"tests/mcp-tools.json").read_text())
        assert tools[:28]==fixture["tools"]
        assert [t["name"] for t in tools[28:]]==["import_preview","import_apply","import_help","copy_pipeline","copy_leads","list_communications"]
        result=call("mcp",rpc("tools/call",name="get_lead",arguments=dict(lead_id=deal)),**agent)["result"]
        assert not result["isError"] and json.loads(result["content"][0]["text"])["id"]==deal,result
        assert call("mcp",rpc("tools/call",name="unknown"),**agent)["error"]["code"]==-32602
        def invoke(tool_name,**args):
            result=call("mcp",rpc("tools/call",name=tool_name,arguments=args),**agent)["result"]
            assert not result["isError"],result
            return json.loads(result["content"][0]["text"])
        examples=dict(pipeline_id=1,lead_id=deal,contact_id=contact,company_id=twin,entity="leads",query="Sale")
        failures={}
        for tool in tools[:24]+tools[-1:]:
            args={k:examples[k] for k in tool["inputSchema"].get("required",[])}
            if tool["name"]=="list_communications": args["lead_id"]=deal
            try:
                invoke(tool["name"],**args)
            except AssertionError as exc:
                failures[tool["name"]]=str(exc)
        assert not failures,failures
        taskid=invoke("add_task",text="From MCP",complete_till=1900000000,lead_id=deal)["id"]
        invoke("complete_task",task_id=taskid,result="Done")
        invoke("add_note",lead_id=deal,text="MCP note")
        invoke("move_lead_stage",lead_id=deal,status_id=1)
        cookie=owner
        assert call(f"tasks/{taskid}")["completed_at"]
        assert any(n["body"]=="MCP note" for n in call(f"deals/{deal}")["notes"])
        call("me/keys/"+str(mcp["id"]),method="DELETE")
        call("mcp",rpc("ping"),status=401,**agent)
        call("me/keys/" + str(key["id"]), method="DELETE")
        call("me", status=401, **bearer)
        guest_role = next(r["id"] for r in call("roles") if r["kind"] == "guest")
        role_edit = dict(name="Guests", rights=["settings.users"], deal_scope="all", pipeline_scope="all")
        call(f"roles/{guest_role}", role_edit, "PATCH", status=400)
        assert call(f"roles/{guest_role}", role_edit | {"rights":[]}, "PATCH")["pipeline_scope"] == "assigned"
        invite = dict(role_id=guest_role, pipeline_ids=[1], access={"days": 7}, note="Test")
        call("invites", invite | {"role_id":builtin}, status=400)
        link = call("invites", invite)
        assert set(call(link["path"][1:])) == {"account"}
        assert link["token"] not in json.dumps(call("invites"))
        call("invites/" + str(link["id"]), method="DELETE")
        call(link["path"][1:], status=404)
        path = call("invites", invite)["path"][1:]
        guest = dict(name="Guest", email="guest@example.test", password="Example-guest-123")
        cookie = ""
        profile = call(path, guest)
        guest_session=cookie
        assert profile["role_kind"] == "guest" and profile["access_until"] > time.time()
        assert [p["id"] for p in call("pipelines")] == [1]
        call(path, guest, status=404)
        call("invites", status=403)
        cookie = owner
        guest_edit = dict(name="Guest", email=guest["email"], role_id=guest_role, pipeline_ids=[1], access_until={"days":30})
        guest_path = "users/" + str(profile["id"])
        call(guest_path, guest_edit | {"pipeline_ids":[]}, "PATCH", status=400)
        call(guest_path, guest_edit | {"role_id":replacement}, "PATCH", status=400)
        call(guest_path, guest_edit, "PATCH")
        assert next(u for u in call("users") if u["id"] == profile["id"])["access_until"] > time.time() + 29 * 86400
        assert {r["status"] for r in call("invites")} == {"accepted","revoked"}
        bulk=dict(action="tags",tags="batch",mode="add")
        original=call(f"deals/{deal}")["tags"]
        call("deals/bulk",dict(**bulk,ids=[deal,987654321]),status=404)
        assert call(f"deals/{deal}")["tags"]==original
        call("deals/bulk",dict(**bulk,query="ids="+str(deal),expected=2),status=409)
        call("deals/bulk",dict(**bulk,query="ids="+str(deal),expected=1))
        assert "batch" in call(f"deals/{deal}")["tags"]
        call("entities/bulk",dict(**bulk,kind="contact",ids=[contact]))
        assert "batch" in call(f"contacts/{contact}")["tags"]
        call("tasks/bulk",dict(action="type",ids=[task],task_type="Meeting"))
        assert call(f"tasks/{task}")["task_type"]=="Meeting"
        copied=call("deals/bulk-copy",dict(ids=[deal],stage_id=1))["ids"]
        assert len(copied)==1 and call(f"deals/{copied[0]}")["contact_id"]==contact
        assert call(f"deals/{deal}")["open_twin"]["id"]==copied[0]
        call("deals/bulk",dict(ids=copied,action="delete",loss_reason="Batch"))
        call(f"deals/{copied[0]}",status=404)
        assert call("tasks/result-hints")["hints"]==[]
        call(f"deals/{deal}/position",dict(board_position=2.5),"PUT")
        assert call(f"deals/{deal}")["board_position"]==2.5
        clone=call(f"deals/{deal}/duplicate",{},status=201)["id"]
        assert call(f"deals/{clone}")["name"].endswith(" (копия)")
        target=next(s["id"] for s in call("stages?pipeline_id=1") if s["kind"]=="won")
        call(f"deals/{clone}",dict(stage_id=target,board_position=-0.25),"PATCH")
        assert call(f"deals/{clone}")["board_position"]==-0.25
        pipes=[p["id"] for p in call("pipelines") if not p["archived_at"]]
        group=call("pipeline-groups",dict(name="Sales"))["id"]
        call("pipeline-order",dict(items=[dict(group=group,pipelines=pipes)]),"PUT")
        assert call("pipelines")[0]["group_id"]==group
        call("pipeline-order",dict(items=[]),"PUT",status=409)
        call(f"pipeline-groups/{group}",method="DELETE")
        layout=call("pipelines/1/card-layout",dict(fields=["price","tags"],show_avatar=False),"PUT")
        assert call("pipelines/1/card-layout")==layout
        for field_layout_path in ("deal-field-order","deal-fields-shown"):
            call(field_layout_path,dict(keys=["price","source"]),"PUT")
            assert call(field_layout_path)==["price","source"]
        call(f"deals/{deal}",dict(tags="Проект, Новый"),"PATCH")
        assert call("deals?"+urlencode(dict(q="проект")))[0]["id"]==deal
        assert any(x["name"]=="Проект" for x in call("deal-tags"))
        assert call("deal-tags/rename",dict(**{"from":"проЕКт","to":"Новый"}))["changed"]==1
        assert call(f"deals/{deal}")["tags"]=="Новый"
        assert call("deal-tags/delete",dict(tag="новый"))["changed"]==1
        assert call("entity-tags?kind=all&q=batch")[0]["tag"]=="batch"
        assert call("integrations/links")==[]
        call("settings/auto-replies",dict(kind="keywords",keywords=[],text="Hi"),status=400)
        for name,fields in [("message-templates",dict(name="Default")),("auto-replies",dict(kind="keywords",keywords=["Help"]))]:
            path="settings/"+name
            saved=call(path,dict(**fields,text="Welcome"),status=201)
            if name=="message-templates":
                assert call("message-templates?q=welcome")[0]==saved
            path_id=path+"/"+str(saved["id"])
            call(path_id,dict(text="Updated"),"PATCH")
            assert call(path)[0]["text"]=="Updated"
            call(path_id,method="DELETE")
            assert not call(path)
        for body in [dict(url="invalid.example",token="test"), dict(source="bitrix24",webhook="https://invalid.example/rest/1/not-a-webhook/"),dict(source="amo",url="test.amocrm.ru",token="invalid token")]:
            call("migration/connect",body,status=400)
        assert call("migration") is None
        call("migration/report",status=404)
        for path in ["maintenance","updates","updates/badge","backup"]:
            call(path,status=404)
        for path in ["maintenance/run","maintenance/compress/run","updates/install","updates/check","updates/seen"]:
            call(path,{},status=404)
        assert call("settings")["public_url"]=="https://crm.example.test"
        call("settings",dict(public_url="https://other.invalid"),"PATCH",400)
        assert not any(n["id"]=="disk" for n in call("notifications"))
        subprocess.run(["psql","-X","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            "INSERT INTO migration_jobs(owner_id,status,token,report_json) VALUES (1,'done','source-secret',jsonb_build_object('totals',42)); INSERT INTO tasks(title,deleted_at) VALUES ('Expired','2020-01-01')"],check=True)
        assert any(t["name"]=="Expired" for t in call("trash/expiring"))
        assert {"migration","trash"}.issubset({n["id"] for n in call("notifications")})
        doomed=call("contacts",dict(name="Trash fixture"))["id"]
        attached=json.loads(transfer(f"contact/{doomed}",b"Trash attachment",201))["id"]
        stored=subprocess.check_output(["psql","-XAtq","-d","http_test","-c",f"SELECT stored_name FROM attachments WHERE id={attached}"]).decode().strip()
        local,=Path(work).rglob(stored)
        call(f"contacts/{doomed}",method="DELETE")
        purge_contact=dict(confirm=True,items=[dict(kind="contact",id=doomed)])
        assert call("trash/purge",purge_contact)["purged"]["contact"]==1
        assert not local.exists()
        assert call("trash/purge",purge_contact)["purged"]["contact"]==0
        expired=next(t for t in call("trash/expiring") if t["name"]=="Expired")
        batch=[dict(kind="task",id=expired["id"])]*2+[dict(kind="contact",id=contact)]
        call("trash/purge",dict(items=batch),status=400)
        assert call("trash/purge",dict(confirm=True,items=batch))["purged"]==dict(task=1,contact=0,company=0,deal=0)
        assert not any(t["name"]=="Expired" for t in call("trash/expiring"))
        assert call("trash/purge",dict(confirm=True,items=batch))["purged"]["task"]==0
        job=call("migration")
        report=call("migration/report")
        assert job["status"]=="done" and job["hasReport"] and report["report"]["totals"]==42
        assert "source-secret" not in json.dumps([job,report])
        call("migration/plan",status=404)
        call("migration/seen",{})
        assert call("migration")["seenAt"]
        subprocess.run(["psql","-X","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            """INSERT INTO migration_jobs(owner_id,status,account_url,progress_json)
               VALUES (1,'planned','amo-csv:test','{"plan":{"merges":[1]},"overview":{"pipelines":[{"id":7,"deals":5}]}}')"""],check=True)
        assert call("migration")["plan"]["mergeCount"]==1
        assert call("migration/report")==report
        assert call("migration/plan")["merges"]==[1]
        assert call("migration/pipelines/7/count")==dict(id=7,count=5)
        assert not any(n["id"]=="migration" for n in call("notifications"))
        extra=call("stages",dict(name="Temporary",pipeline_id=1,position=0))["id"]
        moving=call("deals",dict(name="Temporary",stage_id=extra,owner_id=1))["id"]
        call(f"stages/{extra}",{},"DELETE",409)
        call(f"stages/{extra}?move_to={order[0]}",{},"DELETE",409)
        assert call(f"stages/{extra}?move_to=1",{},"DELETE")["moved"]==1
        assert call(f"deals/{moving}")["stage_id"]==1
        tax=call("custom-fields",dict(entity_type="contact",name="Tax",field_type="text"))["id"]
        call(f"custom-fields/{tax}/values/{contact}",dict(value="7707083893"),"PUT")
        call(f"custom-fields/{tax}",dict(name="ИНН"),"PATCH")
        thread="abcdefghijklmnopqrstuv"
        messages=subprocess.check_output(["psql","-XAtq","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            f"""WITH link AS (INSERT INTO integration_links(name,kind) VALUES('Test','messaging') RETURNING id)
            INSERT INTO deal_communications(deal_id,kind,direction,body,source,integration_id,channel,peer,conv_key)
            SELECT {moving},'message','incoming','test','integration',link.id,'test','peer','{thread}'
            FROM link CROSS JOIN generate_series(1,2) RETURNING id"""],text=True)
        first,last=sorted(map(int,messages.split()))
        assert call("me")["chats"]
        assert call("chats?tab=mine&channel=test")[0]["unseen"]==2
        assert call("chats?tab=waiting")[0]["last_id"]==last
        assert call("chats?before="+str(last))==[]
        call("chats?before=0",status=400)
        seen=f"deals/{moving}/conversations/{thread}/seen"
        assert call(seen,dict(through_id=first))["seen"]==1
        assert call(seen,dict(through_id=first))["seen"]==0
        assert call(seen,dict(through_id=last))["seen"]==1
        preview=call("pipelines/1/copy-preview?owner_id=source&assign=1")
        copied=call("pipelines/1/copy",dict(name="Clone",owner_id=None,assign=True),status=201)
        assert copied["copied"]==preview["count"]>0 and copied["id"]!=1
        assert copied["hidden"]==preview["hidden"]
        clone=copied["id"]
        assert call(f"pipelines/{clone}/card-layout")==dict(layout,pipeline_id=clone)
        assert call(f"stages?pipeline_id={clone}")[0]["name"]==preview["stage"]
        assert call(f"pipelines/{clone}/copy-preview")["count"]==preview["count"]
        assert call("chats")[0]["unseen"]==0
        roomkey="zyxwvutsrqponmlkjihgfe"
        room,msg=map(int,subprocess.check_output(["psql","-XAtq","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            f"""WITH room AS (INSERT INTO chat_rooms(conv_key,peer_key,pipeline_id,title,contact_name,source)
                VALUES('{roomkey}','p',1,'Room','Sender','Test') RETURNING id)
            INSERT INTO deal_communications(chat_id,kind,direction,body,source,integration_id,channel,peer,conv_key)
            SELECT room.id,'message','incoming','hello','integration',c.integration_id,'test','peer','{roomkey}'
            FROM room,deal_communications c WHERE c.id={first} RETURNING chat_id,id"""],text=True).strip().split("|"))
        assert call("chats?q=Sender")[0]["chat_id"]==room
        assert call(f"chats/{room}/communications")[0]["body"]=="hello"
        call(f"chats/{room}/lead",dict(thread=thread),status=404)
        lead=call(f"chats/{room}/lead",dict(thread=roomkey),status=201)["id"]
        call(f"chats/{room}/communications",status=404)
        assert call(f"inbox/{lead}/communications")[0]["id"]==msg
        assert call("chats?q=Sender")[0]["lead_id"]==lead
        assert call(f"inbox/{lead}/conversations/{roomkey}/seen",dict(through_id=msg))["seen"]==1
        assert call("chats?q=Sender")[0]["unseen"]==0
        assert call("colors/used")
        subprocess.run(["psql","-X","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            """INSERT INTO companies(name) SELECT '=CSV '||i FROM generate_series(1,205) i"""],check=True)
        exported=call("export/companies.csv")
        assert len({row["id"] for row in exported})==len(exported)
        assert sum(row["name"].startswith("'=CSV ") for row in exported)==205
        assert any(row["id"]==str(contact) for row in call("export/contacts.csv"))
        assert any(row["id"]==str(moving) and row["stage_name"] for row in call("export/deals.csv"))
        call("import/companies.csv",dict(csv='name\nRollback CSV\n"unfinished'),status=400)
        assert not any(row["name"]=="Rollback CSV" for row in call("export/companies.csv"))
        assert call("import/companies.csv",dict(csv="Название;Сайт\nCSV Co;https://csv.example"))["imported"]==1
        assert call("import/contacts.csv",dict(csv="Имя;Компания;Почта\nTest Person;CSV Co;csv@example.org"))["imported"]==1
        sheet='Сделка;Контакт;Компания;Бюджет ₽;Описание\nCSV test;Test Person;CSV Co;123,5;"one\ntwo"\nInvalid;;;oops;'
        assert call("import/deals.csv",dict(csv=sheet,pipeline_id=1))==dict(imported=1,skipped=1)
        sale=next(row for row in call("export/deals.csv") if row["name"]=="CSV test")
        assert sale["price"]=="124" and sale["company_name"]=="CSV Co" and sale["contact_name"]=="Test Person"
        assert sale["description"]=="one\ntwo"
        retry=call("me/keys",dict(kind="mcp",name="Copy"),status=201)
        agent={"Authorization":"Bearer "+retry["token"]}
        assert invoke("copy_pipeline",pipeline_id=1,preview=True)["count"]>0
        copy_args=dict(pipeline_id=1,name="Retry-safe",request_id="pipeline")
        cloned=invoke("copy_pipeline",**copy_args)
        assert invoke("copy_pipeline",**copy_args)==cloned
        bulk_args=dict(lead_ids=[moving],status_id=1,request_id="leads")
        clones=invoke("copy_leads",**bulk_args)
        assert clones["copied"]==1 and invoke("copy_leads",**bulk_args)==clones
        pipeline=next(p["name"] for p in call("pipelines") if p["id"]==1)
        assert invoke("import_help")["limits"]["chunkRows"]==500
        config=dict(pipeline=pipeline,deal_name="{Sale}",price="Amount",tags=["Sheet"],contact={"name":"Client","email":"Email"})
        columns=["Sale","Amount","Client","Email"]
        preview=invoke("import_preview",kind="new_deals",settings=config,columns=columns,
                       rows=[["SheetOne","123","Alex","alex@sheet.test"]])
        pid=preview["plan_id"]
        ready=invoke("import_preview",plan_id=pid,columns=columns,rows=[["SheetTwo","45","Bob","bob@sheet.test"]],done=True)
        assert ready["status"]=="ready" and ready["rows"]==2,ready
        assert not call("deals?q=SheetOne")
        result=invoke("import_apply",plan_id=pid)
        assert result["status"]=="applied" and invoke("import_apply",plan_id=pid)==result,result
        imported,=call("deals?q=SheetOne")
        assert imported["price"]==123 and "Sheet" in imported["tags"],imported
        update=dict(kind="update_deals",settings={"find":{"deal_id":"Number","pipelines":[pipeline]},"add_tags":["Reviewed"]},
                    rows=[{"Number":imported["id"]}],done=True)
        pending=invoke("import_preview",**update)
        assert pending["status"]=="ready",pending
        invoke("import_apply",plan_id=pending["plan_id"])
        assert "Reviewed" in call("deals?q=SheetOne")[0]["tags"]
        update["settings"]["add_tags"]=["Stale"]
        pending=invoke("import_preview",**update)
        path="import/plans/"+str(pending["plan_id"])
        assert call(path)["status"]=="ready"
        call("deals/"+str(imported["id"]),dict(price=333),"PATCH")
        call(path+"/apply",{},status=409)
        assert "Stale" not in call("deals?q=SheetOne")[0]["tags"]
        subprocess.run(["psql","-XAtq","-d","http_test","-v","ON_ERROR_STOP=1","-c",
                        f"UPDATE import_plans SET summary_json=summary_json-'audience' WHERE id={pending['plan_id']}"],check=True)
        call(path,status=409)
        call(path,method="DELETE")
        call(path,status=404)
        blocked=invoke("import_preview",kind="new_deals",settings=config,columns=columns,rows=[["Bad","oops","C","c@sheet.test"]],done=True)
        assert blocked["status"]=="blocked",blocked
        assert invoke("import_preview",plan_id=blocked["plan_id"],cancel=True)["deleted"]
        # Delegated administration checks the target before and after each change.
        lead_role=call("roles",dict(kind="staff",name="Department lead",deal_scope="group",pipeline_scope="assigned",
                                    rights=["settings.users","settings.roles","tasks.edit"]))["id"]
        lead_user=dict(employee,name="Lead",email="lead@example.test",role_id=lead_role)
        lead_id=call("users",lead_user)["id"]
        original=cookie
        call("login",lead_user)
        assert any(r["id"]==lead_role for r in call("roles"))
        limited=dict(kind="staff",name="Assistant role",deal_scope="own",pipeline_scope="assigned",rights=["tasks.edit"])
        call("roles",limited|{"rights":["settings.maintenance"]},status=400)
        call("roles",limited|{"rights":["tasks.create"]},status=403)
        call("roles",limited|{"pipeline_scope":"all"},status=403)
        call(f"roles/{lead_role}",limited,"PATCH",403)
        assistant=call("roles",limited)["id"]
        trial=dict(employee,name="Assistant",email="assistant@example.test",role_id=assistant)
        for override in [dict(role_id=builtin),dict(pipeline_ids=[99999]),dict(group_id=None)]:
            call("users",trial|override,status=403)
        managed=call("users",trial)["id"]
        assert next(row for row in call("users") if row["id"]==managed)["email"]==trial["email"]
        assert call(f"access-history?type=user&id={managed}")
        for protected in [1,lead_id]:
            call(f"users/{protected}/disable",{},status=403)
            call(f"users/{protected}/password",dict(password="Example-pass-12345"),status=403)
        call(f"users/{managed}",trial|dict(role_id=builtin),"PATCH",403)
        call(f"users/{managed}/disable",{})
        call(f"users/{managed}/enable",{})
        delegate=cookie
        cookie=original
        call(f"users/{managed}",trial|dict(group_id=None),"PATCH")
        cookie=delegate
        call(f"users/{managed}/disable",{},status=403)
        call(f"roles/{assistant}",limited,"PATCH",403)
        call(f"access-history?type=user&id={managed}",status=403)
        cookie=original
        invite_admin=dict(name="Invitations",deal_scope="all",pipeline_scope="assigned",rights=["settings.users"])
        call(f"roles/{lead_role}",invite_admin,"PATCH")
        cookie=delegate
        call("roles",limited,status=403)
        assert call("invites")
        call("invites",invite|dict(pipeline_ids=[99999]),status=403)
        delegated=call("invites",invite)
        assert call(delegated["path"][1:])["account"]
        cookie=original
        call(f"roles/{lead_role}",invite_admin|dict(rights=[]),"PATCH")
        call(delegated["path"][1:],status=404)
        cookie=delegate
        call("invites",status=403)
        cookie=original
        call("me/keys/"+str(retry["id"]),method="DELETE")
        links="integrations/links"
        config=dict(name="Inbox",kind="messaging",url=settings_hook["url"],pipeline_id=1,
                    channels=[dict(code="helpdesk",title="Help desk")],sender_ids=[1],daily_limit=10)
        call(links,dict(config,url="http://192.168.1.1/private"),status=400)
        box=dict(name="Support",kind="mail",url=settings_hook["url"],pipeline_id=1,mailbox="Desk@Example.test")
        call(links,dict(box,mailbox="broken"),status=400)
        call(links,dict(box,personal=True),status=400)
        mailbox=call(links,dict(box,personal=True,owner_id=1),status=201)
        box_path=links+"/"+str(mailbox["id"])
        call(box_path,dict(name="Team"),"PATCH")
        info=next(v for v in call(links) if v["id"]==mailbox["id"])
        assert info["personal"] and info["owner_id"]==1 and not info["inbox_unknown"]
        assert call("me")["comms"]["mail"]==[dict(id=mailbox["id"],name="Team",mailbox="desk@example.test")]
        call(box_path,dict(active=False),"PATCH")
        assert call("me")["comms"]["mail"]==[]
        call(box_path,dict(active=True),"PATCH")
        call(box_path,method="DELETE")
        service=call(links,config,status=201)
        bridge=links+"/"+str(service["id"])
        assert service["token"] and service["secret"]
        info=next(v for v in call(links) if v["id"]==service["id"])
        assert info["sender_ids"]==[1] and "secret" not in info and "token" not in info
        call(bridge,dict(active=False),"PATCH")
        call(bridge,dict(active=True),"PATCH")
        rotated=call(bridge+"/rotate-key",{})
        assert rotated["token"]!=service["token"]
        hook_auth={"Authorization":"Bearer "+rotated["token"]}
        incoming=dict(external_id="example",channel="helpdesk",peer="customer",peer_name="Sender",
                      direction="incoming",text="Hello")
        call("v1/messages",incoming,status=401,Authorization="Bearer "+service["token"])
        call("v1/messages",dict(incoming,channel="other"),status=400,**hook_auth)
        call("v1/channel-status",dict(channel="helpdesk",status="online"),**hook_auth)
        cursor=call("comms/wait")["last"]
        call("comms/wait?after=abc",status=400)
        assert call("comms/wait?after=1")["reset"]
        got=call("v1/messages",incoming,status=201,**hook_auth)
        events=call(f"comms/wait?after={cursor}")["events"]
        assert any(e["communication_id"]==got["id"] and e["inbox_lead_id"]==got["inbox_lead_id"] and e["what"]=="new" for e in events), events
        assert got["inbox_lead_id"] and call("v1/messages",incoming,**hook_auth)==got
        assert call("chats?channel=helpdesk")[0]["last_id"]==got["id"]
        media_url=f"http://127.0.0.1:{receiver.server_port}/sample"
        file=dict(url=media_url,name="sample.mp3",mime="audio/mpeg",size=6)
        call("v1/messages",dict(incoming,external_id="bad",attachments=[dict(file,url="http://192.168.1.1/private")]),status=400,**hook_auth)
        attached=call("v1/messages",dict(incoming,external_id="new",deal_id=moving,attachments=[file]),status=201,**hook_auth)
        assert attached["deal_id"]==moving
        sent=call("v1/messages",dict(incoming,external_id="out",deal_id=moving,direction="outgoing"),status=201,**hook_auth)
        patch=f"v1/messages/{sent['id']}"
        assert call(patch,dict(status="read"),"PATCH",**hook_auth)["status"]=="read"
        assert call(patch,dict(status="sent"),"PATCH",**hook_auth)["status"]=="read"
        voice=call(links,dict(config,name="Voice",kind="telephony",channels=[]),status=201)
        voice_auth={"Authorization":"Bearer "+voice["token"]}
        missed=dict(external_id="missed",direction="incoming",status="missed",deal_id=moving)
        missed["from"]="+79991234567"
        saved=call("v1/calls",missed,status=201,**voice_auth)
        assert call("v1/calls",dict(missed,recording_url=media_url),**voice_auth)==saved
        rows={m["id"]:m for m in call(f"deals/{moving}")["communications"]}
        assert rows[saved["id"]]["has_recording"] and media_url not in json.dumps(rows)
        assert rows[attached["id"]]["external_files"]==[dict(n=0,name="sample.mp3",mime="audio/mpeg",size=6)]
        for media_path in (f"communications/{saved['id']}/recording",f"communications/{attached['id']}/files/0"):
            call(media_path,status=401,Cookie="")
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
            conn.request("GET","/api/"+media_path,headers={"Cookie":cookie})
            res=conn.getresponse()
            content=res.read()
            assert res.status==200 and content==b"sample" and res.getheader("Content-Type")=="audio/mpeg",(res.status,content)
            conn.close()
        call(f"communications/{attached['id']}/files/1",status=404)
        feed=call(f"v4/today/communications?filter[lead_id]={moving}",**sync_headers)["_embedded"]["communications"]
        assert next(m for m in feed if m["id"]==attached["id"])["files"]==[dict(name="sample.mp3",mime="audio/mpeg",size=6)]
        image=dict(name="sample.png",url=media_url.replace("/sample","/photo"),mime="image/png",size=len(png))
        photo=call("v1/messages",dict(incoming,external_id="picture",deal_id=moving,attachments=[image],text=""),status=201,**hook_auth)
        for _ in range(2):
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
            conn.request("GET",f"/api/communications/{photo['id']}/files/0/preview",headers={"Cookie":cookie})
            res=conn.getresponse()
            jpeg=res.read()
            assert res.status==200 and jpeg.startswith(bytes.fromhex("ffd8")), (res.status,jpeg[:100])
            conn.close()
        assert len([t for t in call("tasks") if t["deal_id"]==moving and t["title"]=="Перезвонить"])==1
        profile=call("me")["comms"]
        assert profile["call"] and profile["channels"][0]["code"]=="helpdesk"
        upload_id=json.loads(transfer(f"deal/{moving}",b"Private text",201))["id"]
        call(f"deals/{moving}/messages",dict(channel="helpdesk",to="customer",text="Wrong",attachment_ids=[fid]),status=400)
        message=call(f"deals/{moving}/messages",dict(channel="helpdesk",to="customer",text="Reply",attachment_ids=[upload_id,upload_id]),status=201)
        assert [file["id"] for file in message["attachments"]]==[upload_id]
        assert message["status"]=="pending"
        person=call("contacts",dict(name="Bridge client"))["id"]
        bind=f"deals/{moving}/conversations/{message['thread']}/link-contact"
        call(bind,dict(contact_id=person),status=400)
        call(f"deals/{moving}/contacts",dict(contact_id=person),status=201)
        assert call(bind,dict(contact_id=person))["changed"]>=3
        preference=f"deals/{moving}/mailing-contact?thread={message['thread']}"
        assert call(preference)["contact_id"]==person
        call(preference,dict(contact_id=contact,blocked=True),"PUT",status=409)
        for blocked in [True,False]:
            assert call(preference,dict(contact_id=person,blocked=blocked),"PUT")["blocked"]==blocked
            assert call(preference)["blocked"]==blocked
        assert next(m for m in call(f"deals/{moving}")["communications"] if m["id"]==attached["id"])["contact_id"]==person
        assert any(a["integration_id"]==service["id"] for a in call("mailings/accounts"))
        draft=dict(name="News",text="Hello {имя}",channel="helpdesk",integration_id=service["id"],filters={"owner_id":1})
        call("mailings",dict(draft,pause_sec=1),status=400)
        preview=call("mailings",draft,status=201)
        assert preview["count"]==1 and preview["items"][0]["deal_id"]==moving,preview
        mailing="mailings/"+str(preview["mailing"]["id"])
        assert call("mailings?offset=0&limit=20")[0]["state"]=="draft"
        call(preference,dict(contact_id=person,blocked=True),"PUT")
        assert call(mailing+"/preview",{})["count"]==0
        call(preference,dict(contact_id=person,blocked=False),"PUT")
        assert call(mailing,dict(draft,name="Updated"),"PUT")["mailing"]["name"]=="Updated"
        assert call(mailing+"/stop",{})["state"]=="stopped"
        call(mailing+"/start",{},status=409)
        thread=call("chats?q=Sender&channel=helpdesk")[0]["thread"]
        answer=call(f"chats/{thread}/messages",dict(message_id=got["id"],lead_id=got["inbox_lead_id"],text="Thanks"),status=201)
        assert answer["inbox_lead_id"]==got["inbox_lead_id"]
        assert call(f"deals/{moving}/call",dict(to="+79991234567"),status=202)["request_id"]
        for _ in range(100):
            events=[json.loads(raw) for _,raw in deliveries]
            if sum(item["type"]=="message.send" for item in events)>=2 and any(item["type"]=="call.requested" for item in events): break
            time.sleep(.1)
        assert {v["data"]["text"] for v in events if v["type"]=="message.send"}=={"Reply","Thanks"}
        signed=next(v["data"]["attachments"][0]["url"] for v in events if v["data"].get("text")=="Reply")
        assert signed.startswith(f"https://crm.example.test/api/public/comms-files/{upload_id}?")
        path=signed.removeprefix("https://crm.example.test")
        for url,code in [(path,200),(path[:-1]+("0" if path[-1]!="0" else "1"),404),(path.replace(f"/{upload_id}?",f"/{fid}?"),404),(path+"&exp=1",404)]:
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=5)
            conn.request("GET",url)
            res=conn.getresponse()
            content=res.read()
            assert res.status==code and (code!=200 or content==b"Private text"),(res.status,content[:100])
            conn.close()
        assert any(v["type"]=="call.requested" and v["data"]["deal_id"]==moving for v in events)
        call(f"v1/messages/{message['id']}",dict(status="delivered",external_id="reply"),"PATCH",**hook_auth)
        assert call("me")["comms"]["channels"][0]["remaining"]==8
        rule=call("settings/auto-replies",dict(kind="keywords",keywords=["счёт"],text="Здравствуйте, {имя}",integration_id=service["id"]),status=201)
        msg=dict(incoming,peer="test-client",peer_name="Alex",text="Счет?",external_id="history",history=True)
        call("v1/messages",msg,status=201,**hook_auth)
        assert call("me")["comms"]["channels"][0]["remaining"]==8
        for ext in ["first","second"]:
            call("v1/messages",dict(msg,external_id=ext,history=False),status=201,**hook_auth)
        assert call("me")["comms"]["channels"][0]["remaining"]==7
        for _ in range(100):
            replies=[json.loads(raw)["data"] for _,raw in deliveries if json.loads(raw)["data"].get("to")=="test-client"]
            if replies: break
            time.sleep(.1)
        assert len(replies)==1 and replies[0]["text"]=="Здравствуйте, Alex"
        retry=f"deals/{moving}/communications/{sent['id']}/retry"
        call(retry,{},status=409)
        rejected=call("v1/messages",dict(incoming,external_id="failed",direction="outgoing",deal_id=moving),status=201,**hook_auth)
        call(f"v1/messages/{rejected['id']}",dict(status="failed",error="offline"),"PATCH",**hook_auth)
        retry=f"deals/{moving}/communications/{rejected['id']}/retry"
        retried=call(retry,{})
        assert retried["id"]==rejected["id"] and retried["status"]=="pending" and "peer" not in retried
        call(retry,{},status=409)
        assert call("me")["comms"]["channels"][0]["remaining"]==6
        failed=call(f"deals/{moving}/messages",dict(channel="helpdesk",to="customer",text="offline-test"),status=201)
        for _ in range(100):
            if any(b"offline-test" in data for _,data in deliveries): break
            time.sleep(.1)
        for _ in range(50):
            changed=subprocess.check_output(["psql","-XAtq","-d","http_test","-v","ON_ERROR_STOP=1","-c",
                "UPDATE webhook_deliveries d SET attempts=4,next_attempt_at=0 FROM webhook_events e WHERE d.event_id=e.id AND e.payload_json->>'text'='offline-test' AND d.attempts=1 AND d.locked_until IS NULL RETURNING d.id"])
            if changed.strip(): break
            time.sleep(.1)
        assert changed.strip()
        for _ in range(50):
            row=next(m for m in call(f"deals/{moving}")["communications"] if m["id"]==failed["id"])
            if row["status"]=="failed": break
            time.sleep(.1)
        assert row["status"]=="failed" and row["error_text"]=="HTTP 503",row
        local=time.gmtime(time.time()+3*3600)
        window=dict(start_time=f"{local.tm_hour:02d}:00",end_time=f"{(local.tm_hour+2)%24:02d}:00")
        delayed=call("mailings",dict(draft,start_time=f"{(local.tm_hour+3)%24:02d}:00",end_time=f"{(local.tm_hour+4)%24:02d}:00"),status=201)
        delayed_id=delayed["mailing"]["id"]
        waiting="mailings/"+str(delayed_id)
        assert call(waiting+"/start",{})["total"]==1
        for _ in range(50):
            if call("mailings")[0]["reason"]=="hours": break
            time.sleep(.1)
        assert call(waiting+"/pause",{})["state"]=="paused"
        call(preference,dict(contact_id=person,blocked=True),"PUT")
        subprocess.run(["psql","-XAtq","-d","http_test","-v","ON_ERROR_STOP=1","-c",
            f"UPDATE mailings SET next_ms=0,start_time='{window['start_time']}',end_time='{window['end_time']}' WHERE id={delayed_id}"],check=True)
        assert call(waiting+"/resume",{})["state"]=="running"
        for _ in range(50):
            if call(waiting+"/recipients")[0]["status"]=="skipped": break
            time.sleep(.1)
        assert call("mailings")[0]["skipped"]==1 and call("mailings")[0]["state"]=="done"
        call(preference,dict(contact_id=person,blocked=False),"PUT")
        live=call("mailings",dict(draft,**window),status=201)
        queue="mailings/"+str(live["mailing"]["id"])
        assert call(queue+"/start",{})["total"]==1
        for _ in range(100):
            sent_rows=[json.loads(raw)["data"] for _,raw in deliveries if json.loads(raw)["data"].get("text")=="Hello Bridge client"]
            if sent_rows: break
            time.sleep(.1)
        assert len(sent_rows)==1,call("mailings")
        assert call(queue+"/recipients")[0]["status"]=="pending"
        call(f"v1/messages/{sent_rows[0]['id']}",dict(status="sent"),"PATCH",**hook_auth)
        assert call(queue+"/recipients")[0]["status"]=="sent"
        assert call("mailings")[0]["state"]=="done" and call("mailings")[0]["sent"]==1
        assert call("mailings",draft,status=201)["count"]==0
        call("settings/auto-replies/"+str(rule["id"]),method="DELETE")
        call(links+"/"+str(voice["id"]),method="DELETE")
        call(bridge,method="DELETE")
        assert not any(v["id"]==service["id"] for v in call(links))
        hosted="integrations/hosted"
        ht=dict(id="project",provider="helpteo",url=settings_hook["url"],token="tcrm_"+"a"*43,secret="b"*43,
                channels=["website","telegram","wwchat","max","avito","instagram","facebook","whatsapp"])
        mail67=dict(id="sales",provider="mail67",url=settings_hook["url"],token="tcrm_"+"c"*43,secret="d"*43,mailbox="sales@example.test")
        with open(os.path.join(work,"connections.json"),"w") as f:
            json.dump([ht,mail67],f)
        available=call(hosted)
        assert next(u for u in available[0]["owners"] if u["id"]==1)["pipeline_ids"] is None
        assert "owners" not in available[1]
        assert all(set(u)=={"id","name","pipeline_ids"} for u in available[0]["owners"])
        assert len(available)==2 and "secret" not in str(available) and "url" not in str(available)
        setup=dict(active=True,pipeline_id=1,personal=False,inbox_unknown=True,url="https://ignored.invalid")
        for provider in [ht,ht,mail67]:
            assert call(hosted+"/"+provider["id"],setup)=={"ok":True}
        assert all(v["state"]["active"] for v in call(hosted))
        assert not any(v["name"]=="Helpteo" for v in call(links))
        ht_auth={"Authorization":"Bearer "+ht["token"]}
        mail_auth={"Authorization":"Bearer "+mail67["token"]}
        call(hosted+"/project",dict(setup,owner_id=9999999),status=400)
        call(hosted+"/project",dict(setup,owner_id=1))
        event=dict(channel="telegram",peer="ht:42",text="Request",direction="incoming",external_id="ht-1")
        got=call("v1/messages",event,status=201,**ht_auth)
        assert got["inbox_lead_id"] and got==call("v1/messages",event,**ht_auth)
        leads={got["inbox_lead_id"]}
        for channel in ht["channels"]:
            incoming=dict(event,channel=channel,external_id="ht-"+channel,peer="ht:client123456789",peer_name="Customer")
            leads.add(call("v1/messages",incoming,status=201,**ht_auth)["inbox_lead_id"])
        assert len(leads)==9
        call(f"deals/{moving}/messages",dict(channel="telegram",to="ht:42",text="unrelated"),status=400)
        dialog=next(v for v in call("chats?channel=telegram") if v["last_id"]==got["id"])
        assert dialog["channel_title"]=="Telegram" and dialog["owner_id"]==1
        thread=dialog["thread"]
        answer=call(f"chats/{thread}/messages",dict(message_id=got["id"],lead_id=got["inbox_lead_id"],text="Hello via Helpteo"),status=201)
        for _ in range(100):
            sent_ht=[(h,raw) for h,raw in deliveries if json.loads(raw)["data"].get("text")=="Hello via Helpteo"]
            if sent_ht: break
            time.sleep(.1)
        headers,raw=sent_ht[0]
        assert json.loads(raw)["data"]["to"]=="ht:42"
        signed=headers["x-today-crm-timestamp"].encode()+b"."+raw
        assert headers["x-today-crm-signature"]=="sha256="+hmac.new(ht["secret"].encode(),signed,hashlib.sha256).hexdigest()
        assert call(f"v1/messages/{answer['id']}",dict(status="delivered"),"PATCH",**ht_auth)["status"]=="delivered"
        with_file=dict(event,external_id="ht-file",attachments=[dict(file,id="att-1",url="https://expired.invalid/test")])
        got=call("v1/messages",with_file,status=201,**ht_auth)
        media_path=f"communications/{got['id']}/files/0"
        call(media_path,status=401,Cookie="")
        assert not file_expiries
        for attempt in range(2):
            # Reopen the original message from history. Only CRM sees the signed upstream URL.
            history=call(f"inbox/{got['inbox_lead_id']}/communications")
            row=next(item for item in history if item["id"]==got["id"])
            assert row["external_files"]==[dict(n=0,name="sample.mp3",mime="audio/mpeg",size=6)]
            assert "att-1" not in str(row) and "expired.invalid" not in str(row)
            if attempt:
                time.sleep(1.05)
            conn=http.client.HTTPConnection("127.0.0.1",port,timeout=10)
            conn.request("GET","/api/"+media_path,headers={"Cookie":cookie})
            response=conn.getresponse()
            assert response.status==200 and response.read()==b"sample"
            conn.close()
        assert len(file_expiries)==2 and file_expiries[1]>file_expiries[0]
        manager=hosted+"/project/channels"
        cookie=delegate
        call(manager,dict(action="list"),status=403)
        cookie=original
        call(manager,dict(action="list",url="http://example.test"),status=400)
        call(manager,dict(action="list"),status=403,**ht_auth)
        call(hosted+"/sales/channels",dict(action="list"),status=404)
        snapshot=call(manager,dict(action="list"))
        assert "hidden" not in str(snapshot) and snapshot["channels"][0]["snippet"]=="<script></script>"
        assert [ch["code"] for ch in call(hosted)[0]["channels"]]==["website"]
        denied=call(manager,dict(action="connect",channel="telegram",fields=dict(name="rejected",token="test-only")),status=400)
        assert "hidden" not in str(denied) and "test-only" not in str(denied)
        assert call(hosted)[0]["state"]["owner_id"]==1
        call(manager,dict(action="disconnect",id="site",channel="website"))
        assert not call(hosted)[0]["state"]["active"]
        call(manager,dict(action="update",id="site",channel="website",fields=dict(enabled=True)))
        assert call(hosted)[0]["state"]["active"]
        call(hosted+"/project",dict(active=False))
        call(manager,dict(action="list"))
        call(media_path,status=404)
        assert not call(hosted)[0]["state"]["active"]
        letter={"channel":"email","message_id":"<start@remote.test>","direction":"incoming",
                "from":"Buyer <buyer@remote.test>","to":["sales@example.test"],"subject":"Quote","text":"Hello"}
        call("v1/messages",event,status=400,**mail_auth)
        assert call("v1/messages",dict(letter,headers={"List-Id":"list"}),status=202,**mail_auth)["ignored"]=="list"
        call(hosted+"/sales",dict(setup,personal=True,owner_id=1))
        assert call("v1/messages",letter,status=202,**mail_auth)["ignored"]=="unknown"
        call(hosted+"/sales",setup)
        first=call("v1/messages",letter,status=201,**mail_auth)
        assert first["inbox_lead_id"] and call("v1/messages",letter,**mail_auth)==first
        received=call("v1/messages",dict(letter,deal_id=moving,message_id="quote@test",attachments=[file]),status=201,**mail_auth)
        second=call("v1/messages",dict(letter,in_reply_to="<quote@test>",message_id="again@test"),status=201,**mail_auth)
        assert second["deal_id"]==moving
        row=next(v for v in call(f"deals/{moving}")["communications"] if v["id"]==second["id"])
        assert row["mail"]["from"]["address"]=="buyer@remote.test" and row["reply_to_id"]==received["id"] and "meta_json" not in row
        path=f"deals/{moving}/messages"
        reply=dict(channel="email",text="Our quote",reply_to_id=row["id"])
        call(path,dict(reply,to=["stranger@example.test"]),status=400)
        sent=call(path,reply,status=201)
        assert sent["mail"]["to"][0]["address"]=="buyer@remote.test" and sent["subject"]=="Re: Quote" and sent["status"]=="pending"
        for _ in range(100):
            events=[json.loads(raw)["data"] for _,raw in deliveries if json.loads(raw)["data"].get("text")=="Our quote"]
            if events: break
            time.sleep(.1)
        assert len(events)==1 and events[0]["to"]==["buyer@remote.test"] and events[0]["in_reply_to"]=="again@test"
        patch=f"v1/messages/{sent['id']}"
        assert call(patch,dict(status="sent"),"PATCH",**mail_auth)["status"]=="sent"
        mirror=dict(letter,direction="outgoing",message_id=events[0]["message_id"],to=events[0]["to"])
        mirror["from"]=events[0]["from"]
        assert call("v1/messages",mirror,**mail_auth)["id"]==sent["id"]
        def revert(action, status=200, **headers):
            token=action["undo"]["token"]
            assert len(token)==32 and action["undo"]["label"]
            return call("undo/"+token,{},status=status,**headers)
        a=call("deals",dict(name="Undo A",stage_id=1))["id"]
        b=call("deals",dict(name="Undo B",stage_id=1))["id"]
        batch=call("deals/bulk",dict(ids=[a,b],action="tags",tags="new",mode="add"))
        call(f"deals/{b}",dict(tags="later"),"PATCH")
        revert(batch,403,Cookie=guest_session)
        result=revert(batch)
        assert result["restored"]==1 and result["skipped"]==1
        assert call(f"deals/{a}")["tags"]=="" and call(f"deals/{b}")["tags"]=="later"
        revert(batch,410)
        call("undo/invalid",{},status=400)
        deleted=call(f"deals/{a}",dict(reason="Not a fit"),method="DELETE")
        assert revert(deleted)["restored"]==1
        assert call(f"deals/{a}")["name"]=="Undo A"
        position=call(f"deals/{a}/position",dict(board_position=4.5),"PUT")
        assert revert(position)["restored"]==1
        changed=call(f"custom-fields/{field}/values/{a}",dict(value="A"),"PUT")
        assert revert(changed)["restored"]==1
        item=call("tasks",dict(title="Before",deal_id=a))["id"]
        changed=call(f"tasks/{item}",dict(title="After"),"PATCH")
        assert revert(changed)["restored"]==1 and call(f"tasks/{item}")["title"]=="Before"
        assert revert(call(f"tasks/{item}",method="DELETE"))["restored"]==1
        left=call("contacts",dict(name="Undo left"))["id"]
        right=call("contacts",dict(name="Undo right"))["id"]
        merged=call("merge",dict(kind="contact",target_id=left,source_ids=[right],values={"name":"Both"},custom={}))
        assert revert(merged)["restored"]==1 and call(f"contacts/{right}")["name"]=="Undo right"
        expired=call(f"deals/{a}",dict(tags="expire"),"PATCH")
        subprocess.run(["psql","-X","-d","http_test","-v","ON_ERROR_STOP=1","-c",
                        "UPDATE undo_actions SET created_at='2001-01-01 00:00:00'"],check=True)
        revert(expired,410)
        receiver.shutdown()
        receiver.server_close()
        print("CRM 67 HTTP PostgreSQL OK")
    finally:
        server.terminate()
        server.wait(timeout=10)

if len(sys.argv) > 2:
    with tempfile.TemporaryDirectory() as work:
        secret = os.path.join(work, "owner")
        owner = dict(email="owner@example.test", password="Initial-owner-123")
        env = dict(os.environ, CRM67_DATABASE_URL=sys.argv[2], HOST="127.0.0.1",
                   PORT=str(port), CRM67_OWNER_EMAIL=owner["email"], CRM67_OWNER_PASSWORD_FILE=secret)
        config=os.path.join(work,"hosted.json")
        receiver = http.server.ThreadingHTTPServer(("127.0.0.1",0),Receiver)
        threading.Thread(target=receiver.serve_forever,daemon=True).start()
        env.update(CRM67_CONNECTIONS_FILE=config,CRM67_WEBHOOKS="1",TODAY_CRM_WEBHOOK_ALLOWED_HOSTS="127.0.0.1")
        with open(config,"w") as f:
            json.dump([dict(ht,url=f"http://127.0.0.1:{receiver.server_port}/hook"),dict(mail67,url="https://mail.example.test/hook"),
                       dict(mail67,id="team",mailbox="team@example.test",auto_connect=True,
                            url="https://mail.example.test/team",token="tcrm_"+"e"*43,secret="f"*43)],f)
        provisioned = json.loads(Path(config).read_text())
        for boot in range(4):
            password = owner["password"] if boot == 0 else "Must-not-overwrite-123"
            # Remove the grant, then return it with the same stable ID. Manual
            # pauses must survive both changes, temporary absence must not.
            if boot == 2:
                Path(config).write_text("[]")
            if boot == 3:
                Path(config).write_text(json.dumps(provisioned))
            with open(secret, "w", encoding="utf-8") as f:
                f.write(password + "\n")
            server = subprocess.Popen([os.path.abspath(sys.argv[1])], cwd=work, env=env)
            try:
                for i in range(150):
                    assert server.poll() is None
                    try:
                        assert call("status")["setup"] is False
                        break
                    except ConnectionRefusedError:
                        time.sleep(.1)
                else:
                    raise TimeoutError("bootstrap")
                assert call("login", owner)["role_kind"] == "owner"
                services=call("integrations/hosted")
                if boot == 2:
                    assert services == []
                    assert not call("me")["comms"]["mail"]
                    call("logout", {})
                    continue
                assert services[0]["state"]["active"]==(password==owner["password"]) and services[1]["state"] is None
                assert services[2]["state"]["active"] and services[2]["state"]["inbox_unknown"]
                assert not services[2]["state"]["personal"] and services[2]["state"]["pipeline_id"]==1
                assert "auto_connect" not in str(services)
                if boot:
                    assert [item["code"] for item in services[0]["channels"]]==["website"]
                if password==owner["password"]:
                    call("integrations/hosted/project/channels",dict(action="list"))
                    receiver.shutdown()
                    receiver.server_close()
                    csv_preview()
                    call("integrations/hosted/project",dict(active=False))
                    subprocess.run(["psql","-X","-d",sys.argv[2],"-v","ON_ERROR_STOP=1","-c",
                        """INSERT INTO sessions(token_hash,user_id,expires_at) VALUES ('expired',1,1);
                           INSERT INTO undo_actions(token,user_id,label,changes_json,created_at) VALUES ('expired',1,'Test','{}','2001-01-01');
                           INSERT INTO import_plans(user_id,kind,settings_json,created_at,expires_at) VALUES (1,'new_deals','{}',0,1)"""],check=True)
                elif boot == 1:
                    for _ in range(50):
                        remaining=subprocess.check_output(["psql","-XAtq","-d",sys.argv[2],"-v","ON_ERROR_STOP=1","-c",
                            "SELECT (SELECT count(*) FROM sessions WHERE token_hash='expired')+(SELECT count(*) FROM undo_actions WHERE token='expired')+(SELECT count(*) FROM import_plans WHERE expires_at=1)"])
                        if remaining.strip()==b"0":
                            break
                        time.sleep(.1)
                    assert remaining.strip()==b"0"
                    csv_finish()
                call("logout", {})
            finally:
                server.terminate()
                server.wait(timeout=10)
        print("CRM 67 PostgreSQL bootstrap OK")

if os.environ.get("CRM67_IMPORTED_TEST_URL"):
    with tempfile.TemporaryDirectory() as work:
        files = Path(work) / "data" / "uploads"
        files.mkdir(parents=True)
        (files / ("a" * 48)).write_bytes(b"original")
        env = dict(os.environ, CRM67_DATABASE_URL=os.environ["CRM67_IMPORTED_TEST_URL"],
                   UPLOAD_DIR=str(files), HOST="127.0.0.1", PORT=str(port))
        cookie = "today_session=test1"
        for run in range(2):
            server = subprocess.Popen([os.path.abspath(sys.argv[1])], cwd=work, env=env)
            try:
                for _ in range(150):
                    assert server.poll() is None
                    try:
                        assert call("status") == {"setup": False, "database": "postgresql"}
                        break
                    except ConnectionRefusedError:
                        time.sleep(.1)
                else:
                    raise RuntimeError("Imported server failed to start")
                assert call("me")["email"] == "u1@example.test"
                assert transfer("42/download") == b"original"
                deal = call("deals/1")
                assert deal["name"] == "Team deal"
                task = next(t for t in deal["tasks"] if t["id"] == 70)
                assert task["attachments"][0]["filename"] == "original.txt"
                assert task["checklist"][0]["text"] == "Check"
                if run == 0:
                    cookie = "today_session=test3"
                    transfer("42/download", status=403)
                    cookie = ""
                    call("login", dict(email="u1@example.test", password="test credential"))
                    call("deals/1", dict(price=4321), "PATCH")
                else:
                    assert deal["price"] == 4321
            finally:
                server.terminate()
                server.wait(timeout=10)
        assert not list(Path(work).rglob("*.db*"))
        assert not list(Path(work).rglob("*.sqlite*"))
        print("CRM 67 imported database, session, password, files and restart OK")

"""Static files carry their version, so a phone fetches them once per update."""
import re

from assets import static_version


def test_pages_name_static_files_with_their_version(client):
    page = client.get("/").get_data(as_text=True)
    names = re.findall(r'(?:src|href)="(/static/[^"#]+)', page)
    version = static_version(client.application.static_folder)
    assert names
    assert all(n.endswith((f"?v={version}", ".woff2")) for n in names)
    assert "immutable" in client.get(names[0]).headers["Cache-Control"]
    assert "immutable" not in client.get(names[0].split("?")[0]).headers["Cache-Control"]


def test_the_service_worker_has_the_same_version(client):
    response = client.get("/sw.js")
    assert f"VERSION = '{static_version(client.application.static_folder)}'" in response.get_data(as_text=True)
    assert response.headers["Cache-Control"] == "no-cache"

# Lokale API

Basis-URL: `http://127.0.0.1:47800/api/v1`. Der Port ist in den Einstellungen änderbar, dort lässt sich die API auch ausschalten. Aus dem Netzwerk ist sie nicht erreichbar.

## Anmeldung

Jede Anfrage braucht den Schlüssel aus den Einstellungen:

```
Authorization: Bearer <Schlüssel>
```

Die App erzeugt ihn beim ersten Start. Beim Erneuern wird der alte sofort ungültig. Die API sendet keine CORS-Freigabe und lehnt Anfragen ab, deren `Host` nicht `127.0.0.1` oder `localhost` ist. So kommen Webseiten im Browser nicht heran.

## Endpunkte

| Methode | Pfad | Wirkung |
|---|---|---|
| GET | `/monitors` | Alle Monitore mit Werten |
| GET | `/monitors/{id}` | Ein Monitor |
| PATCH | `/monitors/{id}` | `input`, `brightness`, `contrast`, `volume` setzen, einzeln oder zusammen |
| PUT | `/monitors/{id}/desktop` | `{"active": false}` schaltet in Windows ab, `true` aktiviert |
| POST | `/desktop/activate-all` | Alle Monitore aktivieren |
| GET | `/automation` | `{"paused": false}` |
| PUT | `/automation` | Mit `{"paused": true}` pausieren, mit `false` fortsetzen |

## Monitor

```json
{
  "id": "MSI3CD7",
  "name": "MPG271QX OLED",
  "reachable": true,
  "desktopActive": true,
  "input": { "code": 15, "name": "DisplayPort" },
  "inputs": [
    { "code": 15, "name": "DisplayPort", "isPc": true },
    { "code": 16, "name": "USB-C", "isPc": false }
  ],
  "brightness": 10,
  "contrast": 70,
  "volume": 50,
  "refreshRateHz": 360.0,
  "colorPreset": "7500 K",
  "usageHours": null
}
```

- `id` ist die EDID-Kennung. Bei zwei gleichen Modellen hängt die App `-2` an.
- `null` heißt, dass der Monitor den Wert nicht liefert.
- `refreshRateHz` kommt aus Windows und ist bei abgeschaltetem Monitor `null`.
- `brightness`, `contrast` und `volume` gehen von 0 bis 100.
- Zum Setzen des Eingangs reicht der Code: `{"input": 16}`.

`PATCH` und `PUT` antworten mit dem neuen Zustand. Wechselt der Eingang, gilt danach auch die Regel des Monitors, sofern die Automatik nicht pausiert ist.

Der Eingang wird erst gewechselt, wenn alle anderen Werte gesetzt sind. Schlägt ein Wert fehl, bleiben die vorher gesetzten bestehen.

Manche Monitore bestätigen einen Wert, ohne ihn zu übernehmen, zum Beispiel den Kontrast in einem gesperrten Bildmodus. Die Antwort enthält deshalb immer den Wert, den der Monitor danach meldet.

## Fehler

```json
{ "error": { "code": "last_active_monitor", "message": "last active monitor cannot be deactivated" } }
```

| Status | `code` | Bedeutung |
|---|---|---|
| 400 | `invalid_value` | Wert ungültig oder Eingang unbekannt |
| 401 | `unauthorized` | Schlüssel fehlt oder ist falsch |
| 403 | `forbidden_host` | `Host` nicht erlaubt |
| 404 | `not_found` | Monitor oder Pfad unbekannt |
| 405 | `method_not_allowed` | Methode gibt es für diesen Pfad nicht |
| 409 | `last_active_monitor` | Der letzte aktive Monitor bleibt an |
| 409 | `not_supported` | Monitor kann diesen Wert nicht |
| 500 | `desktop_failed` | Windows hat die Änderung nicht übernommen |
| 500 | `enumeration_failed` | Die Monitore ließen sich nicht auflisten |
| 503 | `monitor_unreachable` | Monitor antwortet nicht |
| 503 | `input_not_confirmed` | Der Monitor hat den neuen Eingang nicht bestätigt |
| 503 | `no_nvidia` | Keine NVIDIA-Grafikkarte gefunden |

`message` ist englisch und für Menschen gedacht. Skripte sollten nur `code` auswerten.

## Beispiel

MSI auf den Laptop umschalten:

```powershell
$h = @{ Authorization = "Bearer $env:MONITOR_SWITCH_KEY" }
Invoke-RestMethod http://127.0.0.1:47800/api/v1/monitors/MSI3CD7 -Method Patch -Headers $h -ContentType application/json -Body '{"input":16}'
```

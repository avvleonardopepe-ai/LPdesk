import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter_hbb/common.dart';
import 'package:flutter_hbb/models/platform_model.dart';
import 'package:path/path.dart' as p;

/// Schermata "Sempre attivo". Il lavoro lo fa il processo `--sempre-attivo`
/// (src/sempre_attivo.rs): qui si scrivono la configurazione e i comandi e si
/// leggono gli stati dei PC, tutti in file JSON.
class SempreAttivoPage extends StatefulWidget {
  const SempreAttivoPage({Key? key}) : super(key: key);

  @override
  State<SempreAttivoPage> createState() => _SempreAttivoPageState();
}

const _verde = Color(0xFF2E9E4F);
const _rosso = Color(0xFFD93F3C);
const _blu = Color(0xFF2F7DE1);
const _ambra = Color(0xFFB7791F);

class _SempreAttivoPageState extends State<SempreAttivoPage> {
  Map<String, dynamic> _cfg = {};
  List<Map<String, dynamic>> _stati = [];
  String _principale = '';
  String _avviso = '';
  Timer? _timer;
  final _nome = TextEditingController();

  String get _pc => (Platform.environment['COMPUTERNAME'] ?? 'PC')
      .replaceAll(RegExp(r'[^\p{L}\p{N}_-]', unicode: true), '')
      .toUpperCase();
  Directory get _locale =>
      Directory(p.join(Platform.environment['APPDATA'] ?? '.', 'LPdesk'));
  File get _fileCfg => File(p.join(_locale.path, 'sempre-attivo.json'));
  String get _cartella => (_cfg['cartella'] ?? '').toString();
  Directory get _condivisa => Directory(_cartella.isEmpty
      ? p.join(_locale.path, 'condivisa')
      : p.join(_cartella, 'LPdesk - Sempre attivo'));
  bool get _attivo => _cfg['attivo'] == true;
  List<Map<String, dynamic>> get _programmi =>
      ((_cfg['programmi'] as List?) ?? [])
          .whereType<Map>()
          .map((e) => Map<String, dynamic>.from(e))
          .toList();
  int get _ora => DateTime.now().millisecondsSinceEpoch ~/ 1000;

  @override
  void initState() {
    super.initState();
    _carica(prima: true);
    _timer = Timer.periodic(const Duration(seconds: 5), (_) => _carica());
  }

  @override
  void dispose() {
    _timer?.cancel();
    _nome.dispose();
    super.dispose();
  }

  Future<Map<String, dynamic>?> _leggi(File f) async {
    try {
      final v = jsonDecode(await f.readAsString());
      return v is Map ? Map<String, dynamic>.from(v) : null;
    } catch (_) {
      return null;
    }
  }

  Future<void> _scrivi(File f, Map<String, dynamic> v) async {
    await f.parent.create(recursive: true);
    final tmp = File('${f.path}.nuovo');
    await tmp.writeAsString(const JsonEncoder.withIndent('  ').convert(v),
        flush: true);
    await tmp.rename(f.path);
  }

  Future<void> _carica({bool prima = false}) async {
    final cfg = await _leggi(_fileCfg);
    if (cfg != null) _cfg = cfg;
    if (prima) {
      if (_programmi.isEmpty) _cfg['programmi'] = await _trovaProgrammi();
      _nome.text = (_cfg['etichetta'] ?? '').toString();
    }
    final stati = <Map<String, dynamic>>[];
    try {
      if (await _condivisa.exists()) {
        await for (final f in _condivisa.list()) {
          final n = p.basename(f.path);
          if (f is File && n.startsWith('stato-') && n.endsWith('.json')) {
            final v = await _leggi(f);
            if (v != null && v['pc'] is String) stati.add(v);
          }
        }
      }
    } catch (_) {}
    final pr =
        await _leggi(File(p.join(_condivisa.path, 'principale.json')));
    _principale = (pr?['pc'] ?? '').toString();
    stati.sort((a, b) {
      int peso(Map m) => m['pc'] == _principale ? 0 : 1;
      final d = peso(a) - peso(b);
      return d != 0 ? d : '${a['pc']}'.compareTo('${b['pc']}');
    });
    _stati = stati;
    if (mounted) setState(() {});
  }

  /// Cerca LexAgenda e LPfatture fra i programmi installati.
  Future<List<Map<String, dynamic>>> _trovaProgrammi() async {
    final trovati = <String, String>{};
    const chiavi = [
      r'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall',
      r'HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall',
      r'HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall',
    ];
    for (final k in chiavi) {
      try {
        final r = await Process.run('reg', ['query', k, '/s']);
        var nome = '';
        var icona = '';
        void chiudi() {
          for (final n in ['LexAgenda', 'LPfatture']) {
            if (nome.toLowerCase().contains(n.toLowerCase()) &&
                icona.toLowerCase().endsWith('.exe') &&
                !p.basename(icona).toLowerCase().startsWith('unins') &&
                File(icona).existsSync()) {
              trovati.putIfAbsent(n, () => icona);
            }
          }
          nome = '';
          icona = '';
        }

        for (final riga in '${r.stdout}'.split(RegExp(r'\r?\n'))) {
          if (riga.startsWith('HKEY')) chiudi();
          final m = RegExp(r'^\s+(DisplayName|DisplayIcon)\s+REG_\w+\s+(.*)$')
              .firstMatch(riga);
          if (m == null) continue;
          final v = m.group(2)!.trim();
          if (m.group(1) == 'DisplayName') {
            nome = v;
          } else {
            icona = v.replaceAll('"', '').replaceAll(RegExp(r',-?\d+$'), '');
          }
        }
        chiudi();
      } catch (_) {}
    }
    return ['LexAgenda', 'LPfatture']
        .where(trovati.containsKey)
        .map((n) => <String, dynamic>{'nome': n, 'exe': trovati[n]})
        .toList();
  }

  Future<void> _salva(Map<String, dynamic> cambi) async {
    // Si riparte dal file: il controllo potrebbe averlo appena modificato.
    final base = await _leggi(_fileCfg) ?? _cfg;
    _cfg = {...base, 'programmi': _cfg['programmi'], ...cambi};
    try {
      await _scrivi(_fileCfg, _cfg);
      _avviso = '';
    } catch (e) {
      _avviso = 'Impostazioni non salvate: $e';
    }
    if (mounted) setState(() {});
  }

  Future<void> _attiva(bool si) async {
    if (si) {
      if (!bind.mainIsInstalled()) {
        return setState(() => _avviso =
            'Prima installa LPdesk su questo PC: la versione portatile non può restare sempre attiva.');
      }
      if (_programmi.isEmpty) {
        return setState(
            () => _avviso = 'Aggiungi almeno un programma da tenere aperto.');
      }
      final pr = File(p.join(_condivisa.path, 'principale.json'));
      try {
        // Il primo PC attivato diventa il principale.
        if (!await pr.exists()) await _scrivi(pr, {'pc': _pc, 'ora': _ora});
      } catch (e) {
        return setState(() => _avviso = 'La cartella non è scrivibile: $e');
      }
    }
    await _salva({'attivo': si, 'etichetta': _nome.text.trim()});
    try {
      await Process.start(Platform.resolvedExecutable, ['--sempre-attivo'],
          mode: ProcessStartMode.detached);
    } catch (e) {
      setState(() => _avviso = 'Controllo non avviato: $e');
    }
    await _carica();
  }

  Future<void> _comando(String pc, String azione) async {
    try {
      await _scrivi(File(p.join(_condivisa.path, 'comando-$pc.json')),
          {'azione': azione, 'ora': _ora});
      showToast(pc == _pc
          ? 'Fatto'
          : 'Richiesta inviata: arriva con la sincronizzazione della cartella');
    } catch (e) {
      setState(() => _avviso = 'Comando non inviato: $e');
    }
  }

  Future<void> _conferma(
      String titolo, String testo, Future<void> Function() fai) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (c) => AlertDialog(
        title: Text(titolo),
        content: SizedBox(width: 360, child: Text(testo)),
        actions: [
          IconButton(
              tooltip: 'Annulla',
              onPressed: () => Navigator.pop(c, false),
              icon: const Icon(Icons.close, color: _rosso)),
          IconButton(
              tooltip: 'Conferma',
              onPressed: () => Navigator.pop(c, true),
              icon: const Icon(Icons.check, color: _verde)),
        ],
      ),
    );
    if (ok == true) await fai();
  }

  Future<void> _rendiPrincipale(String pc) async {
    try {
      await _scrivi(File(p.join(_condivisa.path, 'principale.json')),
          {'pc': pc, 'ora': _ora});
    } catch (e) {
      _avviso = 'Modifica non riuscita: $e';
    }
    await _carica();
  }

  Future<void> _scegliCartella() async {
    final d = await FilePicker.platform.getDirectoryPath(
        dialogTitle: 'Cartella sincronizzata su tutti i PC');
    if (d != null) await _salva({'cartella': d});
    await _carica();
  }

  Future<void> _aggiungiProgramma() async {
    final r = await FilePicker.platform.pickFiles(
        dialogTitle: 'Programma da tenere aperto',
        type: FileType.custom,
        allowedExtensions: ['exe']);
    final f = r?.files.single.path;
    if (f == null) return;
    await _salva({
      'programmi': [
        ..._programmi.where((x) => x['exe'] != f),
        {'nome': p.basenameWithoutExtension(f), 'exe': f},
      ]
    });
  }

  String _ore(dynamic t) {
    if (t is! int || t <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(t * 1000);
    String due(int n) => n.toString().padLeft(2, '0');
    final oggi = DateTime.now();
    final h = 'alle ${due(d.hour)}:${due(d.minute)}';
    return d.day == oggi.day && d.month == oggi.month && d.year == oggi.year
        ? h
        : 'il ${due(d.day)}/${due(d.month)} $h';
  }

  String _nomePc(Map s) {
    final n = (s['nome'] ?? '').toString().trim();
    return n.isEmpty ? '${s['pc']}' : n;
  }

  bool _risponde(Map s) {
    final t = s['ora'];
    final m = s['minuti'] is int ? s['minuti'] as int : 15;
    return s['attivo'] == true && t is int && _ora - t <= m * 60;
  }

  Widget _tondo(IconData i, String testo, Color c, VoidCallback f) {
    return Column(mainAxisSize: MainAxisSize.min, children: [
      Material(
        color: c.withOpacity(0.15),
        shape: const CircleBorder(),
        child: IconButton(
            iconSize: 22,
            padding: const EdgeInsets.all(12),
            tooltip: testo,
            icon: Icon(i, color: c),
            onPressed: f),
      ),
      const SizedBox(height: 4),
      Text(testo, style: const TextStyle(fontSize: 12)),
    ]);
  }

  Widget _etichetta(String t, Color c) => Container(
        padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 3),
        decoration: BoxDecoration(
            color: c.withOpacity(0.15),
            borderRadius: BorderRadius.circular(12)),
        child: Text(t, style: TextStyle(fontSize: 12, color: c)),
      );

  Widget _scheda(List<Widget> figli) => Container(
        width: 540,
        margin: const EdgeInsets.only(top: 12),
        padding: const EdgeInsets.all(16),
        decoration: BoxDecoration(
            color: Theme.of(context).colorScheme.background,
            border: Border.all(color: Theme.of(context).dividerColor),
            borderRadius: BorderRadius.circular(16)),
        child: Column(
            crossAxisAlignment: CrossAxisAlignment.start, children: figli),
      );

  Widget _riga(IconData i, String nome, String sotto, String stato) {
    final ok = stato == 'attivo' || stato == 'pronto';
    final attesa = stato == 'in attesa' || stato == 'in avvio' ||
        stato == 'aperto' || stato.isEmpty;
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 7),
      child: Row(children: [
        Icon(i, size: 20),
        const SizedBox(width: 12),
        Expanded(
            child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
              Text(nome),
              if (sotto.isNotEmpty) _piccolo(sotto),
            ])),
        Icon(
            ok
                ? Icons.check
                : attesa
                    ? Icons.schedule
                    : Icons.error_outline,
            size: 20,
            color: ok
                ? _verde
                : attesa
                    ? Theme.of(context).hintColor
                    : _ambra),
      ]),
    );
  }

  Widget _piccolo(String t) => Text(t,
      style: TextStyle(fontSize: 12, color: Theme.of(context).hintColor));

  Widget _schedaPc(Map<String, dynamic> s) {
    final pc = '${s['pc']}';
    final risponde = _risponde(s);
    final primo = pc == _principale;
    final lavora = risponde && s['lavora'] == true;
    final sotto = !risponde
        ? (s['attivo'] == true
            ? 'Non risponde · ultimo segnale ${_ore(s['ora'])}'
            : 'Disattivato')
        : [
            s['in_carica'] == true ? 'In carica' : 'A batteria',
            lavora
                ? 'al lavoro'
                : 'in attesa, subentra dopo ${s['minuti'] ?? 15} min',
          ].join(' · ');
    final programmi = (s['programmi'] as List?)?.whereType<Map>() ?? [];
    return _scheda([
      Row(children: [
        const Icon(Icons.laptop_windows),
        const SizedBox(width: 12),
        Expanded(
            child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
              Text(_nomePc(s) + (pc == _pc ? ' (questo PC)' : ''),
                  style: const TextStyle(fontWeight: FontWeight.w600)),
              _piccolo(sotto),
            ])),
        _etichetta(primo ? 'Principale' : 'Riserva',
            !risponde ? _ambra : primo ? _verde : _blu),
      ]),
      if (risponde) ...[
        const SizedBox(height: 8),
        for (final x in programmi)
          _riga(
              '${x['nome']}'.toLowerCase().contains('fatture')
                  ? Icons.receipt_long_outlined
                  : '${x['nome']}'.toLowerCase().contains('lexagenda')
                      ? Icons.balance
                      : Icons.apps,
              '${x['nome']}',
              [
                if ('${x['stato']}' != 'attivo') '${x['stato']}',
                if (_ore(x['dati']).isNotEmpty)
                  '${'${x['nome']}'.toLowerCase().contains('lexagenda') ? 'Posta aggiornata' : 'Dati aggiornati'} ${_ore(x['dati'])}',
              ].join(' · '),
              '${x['stato']}'),
        _riga(Icons.screen_share_outlined, 'LPdesk', 'Pronto al collegamento',
            'pronto'),
      ],
      const SizedBox(height: 12),
      Row(mainAxisAlignment: MainAxisAlignment.spaceEvenly, children: [
        if (pc != _pc && '${s['id'] ?? ''}'.isNotEmpty)
          _tondo(Icons.screen_share_outlined, 'Collegati', _verde,
              () => connect(context, '${s['id']}')),
        if (risponde)
          _tondo(
              Icons.refresh,
              'Riavvia',
              _blu,
              () => _conferma(
                  'Riavviare i programmi?',
                  'Su ${_nomePc(s)} i programmi vengono chiusi e riaperti. Salva prima il lavoro in corso: se un programma non si chiude entro 10 secondi viene chiuso forzatamente.',
                  () => _comando(pc, 'riavvia'))),
        if (!primo)
          _tondo(Icons.swap_horiz, 'Principale', _blu,
              () => _rendiPrincipale(pc)),
        if (s['attivo'] == true)
          _tondo(
              Icons.power_settings_new,
              'Disattiva',
              _rosso,
              () => _conferma(
                  'Disattivare Sempre attivo?',
                  '${_nomePc(s)} torna al comportamento normale: può sospendersi e i programmi non vengono più riaperti. Si riattiva solo da quel PC.',
                  () => pc == _pc ? _attiva(false) : _comando(pc, 'disattiva')))
        else if (pc == _pc)
          _tondo(Icons.power_settings_new, 'Attiva', _verde,
              () => _attiva(true)),
      ]),
    ]);
  }

  @override
  Widget build(BuildContext context) {
    final alLavoro =
        _stati.where((s) => _risponde(s) && s['lavora'] == true).toList();
    final mioStato = _stati.any((s) => s['pc'] == _pc);
    return ListView(
        padding: const EdgeInsets.fromLTRB(15, 15, 15, 15),
        children: [
          Align(
            alignment: Alignment.topLeft,
            child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text('Sempre attivo', style: TextStyle(fontSize: 20)),
                  _piccolo(alLavoro.isEmpty
                      ? 'Nessun PC sta lavorando in questo momento'
                      : 'Il lavoro lo sta facendo ${alLavoro.map(_nomePc).join(' e ')}'),
                  if (_avviso.isNotEmpty)
                    Padding(
                        padding: const EdgeInsets.only(top: 8),
                        child: SizedBox(
                            width: 540,
                            child: Text(_avviso,
                                style: const TextStyle(color: _rosso)))),
                  for (final s in _stati) _schedaPc(s),
                  _scheda([
                    Row(children: [
                      const Expanded(
                          child: Text('Impostazioni di questo PC',
                              style: TextStyle(fontWeight: FontWeight.w600))),
                      if (!mioStato && !_attivo)
                        _tondo(Icons.power_settings_new, 'Attiva', _verde,
                            () => _attiva(true)),
                    ]),
                    const SizedBox(height: 8),
                    TextField(
                        controller: _nome,
                        maxLength: 24,
                        decoration: InputDecoration(
                            labelText: 'Nome da mostrare',
                            hintText: _pc,
                            counterText: ''),
                        onSubmitted: (v) => _salva({'etichetta': v.trim()})),
                    const SizedBox(height: 12),
                    Row(children: [
                      Expanded(
                          child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                            const Text('Cartella comune ai PC'),
                            _piccolo(_cartella.isEmpty
                                ? 'Non scelta: i PC non si vedono tra loro. Scegli una cartella sincronizzata, per esempio di Google Drive.'
                                : _cartella),
                          ])),
                      IconButton(
                          tooltip: 'Scegli la cartella',
                          onPressed: _scegliCartella,
                          icon: const Icon(Icons.folder_open, color: _blu)),
                    ]),
                    const Divider(),
                    Row(children: [
                      const Expanded(child: Text('Programmi da tenere aperti')),
                      IconButton(
                          tooltip: 'Aggiungi un programma',
                          onPressed: _aggiungiProgramma,
                          icon: const Icon(Icons.add, color: _verde)),
                    ]),
                    for (final x in _programmi)
                      Row(children: [
                        Expanded(
                            child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                              Text('${x['nome']}'),
                              _piccolo('${x['exe']}'),
                            ])),
                        IconButton(
                            tooltip: 'Togli',
                            onPressed: () => _salva({
                                  'programmi': _programmi
                                      .where((y) => y['exe'] != x['exe'])
                                      .toList()
                                }),
                            icon: const Icon(Icons.close, color: _rosso)),
                      ]),
                  ]),
                ]),
          ),
        ]);
  }
}
